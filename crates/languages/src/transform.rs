//! One-shot WebAssembly text transforms. No imports, shared state, WASI, or
//! automatic entry point. Only the selected UTF-8 bytes cross into the guest.
use wasmi::{Config, EnforcedLimits, Engine, Linker, Module, Store, StoreLimitsBuilder, TrapCode};

pub const MAX_MODULE: usize = 64 * 1024;
pub const MAX_TEXT: usize = 64 * 1024;
const MAX_MEMORY: usize = 1024 * 1024;
const FUEL: u64 = 2_000_000;

/// The guest exports one linear memory named "memory". Input starts at byte
/// zero, and transform(input_len: i32) -> i32 returns the byte count to read
/// from the same address. A failed transform never returns partial output.
pub fn run(bytes: &[u8], text: &str) -> Result<String, String> {
    if bytes.len() > MAX_MODULE {
        return Err("Transform module exceeds 64 KiB.".into());
    }
    if text.len() > MAX_TEXT {
        return Err("Select up to 64 KiB of text.".into());
    }

    // A fresh engine and store bound the lifetime of compiled code, globals
    // and guest memory to this invocation. Validate the binary before linking.
    let mut config = Config::default();
    config
        .enforced_limits(EnforcedLimits::strict())
        .ignore_custom_sections(true)
        .allow_start_fn(false)
        .wasm_multi_memory(false)
        .set_max_recursion_depth(64)
        .set_max_stack_height(64 * 1024)
        .consume_fuel(true);
    let engine = Engine::new(&config);
    let module = Module::new(&engine, bytes)
        .map_err(|_| "Invalid or unsupported WebAssembly module. Start functions are disabled.")?;
    if module.imports().next().is_some() {
        return Err("Transforms cannot import functions, memory or other host resources.".into());
    }
    let limits = StoreLimitsBuilder::new()
        .instances(1)
        .memories(1)
        .tables(1)
        .table_elements(1024)
        .memory_size(MAX_MEMORY)
        .trap_on_grow_failure(true)
        .build();
    let mut store = Store::new(&engine, limits);
    store.limiter(|limits| limits);
    store.set_fuel(FUEL).map_err(|e| e.to_string())?;
    let instance = Linker::new(&engine)
        .instantiate_and_start(&mut store, &module)
        .map_err(|e| format!("Cannot initialize transform. {e}"))?;
    let memory = instance
        .get_memory(&store, "memory")
        .filter(|m| m.data_size(&store) >= MAX_TEXT)
        .ok_or("Export at least one page of linear memory as memory.")?;
    let transform = instance
        .get_typed_func::<i32, i32>(&store, "transform")
        .map_err(|_| "Export transform(i32) returning i32.")?;
    memory
        .write(&mut store, 0, text.as_bytes())
        .map_err(|e| e.to_string())?;
    let len =
        transform
            .call(&mut store, text.len() as i32)
            .map_err(|e| match e.as_trap_code() {
                Some(TrapCode::OutOfFuel) => "Transform exceeded its execution budget.".to_string(),
                _ => format!("Transform stopped. {e}"),
            })?;
    if !(0..=MAX_TEXT as i32).contains(&len) {
        return Err("Transform returned an invalid length. Output is limited to 64 KiB.".into());
    }
    let output = std::str::from_utf8(&memory.data(&store)[..len as usize])
        .map_err(|_| "Transform output must be UTF-8.")?;
    if output
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\t' | '\r' | '\n'))
    {
        return Err("Transform output contains unsupported control characters.".into());
    }
    Ok(output.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    const DEMO: &[u8] = include_bytes!("../../../examples/wasm/uppercase.wasm");

    fn guest(body: &str) -> Vec<u8> {
        wat::parse_str(format!(
            r#"(module (memory (export "memory") 1)
                (func (export "transform") (param i32) (result i32) {body}))"#
        ))
        .unwrap()
    }

    #[test]
    fn checked_in_demo_matches_source_and_preserves_unicode() {
        let source = include_str!("../../../examples/wasm/uppercase.wat");
        assert_eq!(DEMO, wat::parse_str(source).unwrap());
        assert_eq!(run(DEMO, "aZ{é🐈\r\n\tz").unwrap(), "AZ{é🐈\r\n\tZ");
        assert_eq!(run(DEMO, "").unwrap(), "");
        assert_eq!(
            run(DEMO, &"a".repeat(MAX_TEXT)).unwrap(),
            "A".repeat(MAX_TEXT)
        );
    }

    #[test]
    fn rejects_imports_start_functions_invalid_modules_and_wrong_exports() {
        let imports =
            wat::parse_str(r#"(module (import "wasi_snapshot_preview1" "fd_write" (func)))"#)
                .unwrap();
        assert!(run(&imports, "").unwrap_err().contains("cannot import"));
        for source in [
            r#"(module (func $init) (start $init)
                (memory (export "memory") 1)
                (func (export "transform") (param i32) (result i32) local.get 0))"#,
            r#"(module (memory (export "memory") 1) (func (export "transform")))"#,
            r#"(module (func (export "transform") (param i32) (result i32) local.get 0))"#,
        ] {
            assert!(run(&wat::parse_str(source).unwrap(), "").is_err());
        }
        assert!(run(&DEMO[..12], "").is_err());
        assert!(
            run(&vec![0; MAX_MODULE + 1], "")
                .unwrap_err()
                .contains("64 KiB")
        );
        assert!(run(DEMO, &"é".repeat(MAX_TEXT / 2 + 1)).is_err());
    }

    #[test]
    fn bounds_execution_stack_and_memory() {
        let loop_forever = guest("(loop br 0) i32.const 0");
        assert!(
            run(&loop_forever, "")
                .unwrap_err()
                .contains("execution budget")
        );
        assert!(run(&guest("local.get 0 call 0"), "").is_err());
        assert!(run(&guest("i32.const 16 memory.grow drop i32.const 0"), "").is_err());
        let large = wat::parse_str(
            r#"(module (memory (export "memory") 17)
            (func (export "transform") (param i32) (result i32) local.get 0))"#,
        )
        .unwrap();
        assert!(run(&large, "").is_err());
        assert_eq!(run(DEMO, "works again").unwrap(), "WORKS AGAIN");
    }

    #[test]
    fn rejects_traps_invalid_lengths_binary_and_invalid_utf8() {
        for body in [
            "unreachable",
            "i32.const -1",
            "i32.const 65537",
            "i32.const 0 i32.const 255 i32.store8 i32.const 1",
            "i32.const 0 i32.const 0 i32.store8 i32.const 1",
        ] {
            assert!(run(&guest(body), "text").is_err(), "{body}");
        }
    }
}
