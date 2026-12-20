//! Run with cargo bench -p ale-editor-core --bench responsiveness.
//! Emit raw per-sample nanoseconds to stdout and a summary to stderr.
use ale_editor_core::{AddCursor, EditorBuffer, Movement};
use std::{hint::black_box, time::Instant};

fn measure(name: &str, budget_us: u128, mut run: impl FnMut()) -> bool {
    for _ in 0..3 {
        run();
    }
    let mut times = Vec::new();
    for n in 0..51 {
        let start = Instant::now();
        run();
        let nanos = start.elapsed().as_nanos();
        println!("{name},{n},{nanos}");
        times.push(nanos);
    }
    times.sort_unstable();
    let p95 = times[48];
    eprintln!(
        "{name:32} p50 {:>10.2} µs   p95 {:>10.2} µs   budget {budget_us} µs",
        times[25] as f64 / 1000.,
        p95 as f64 / 1000.
    );
    p95 <= budget_us * 1000
}

fn main() {
    println!("case,sample,nanoseconds");
    let mut ok = true;
    for (name, chunk) in [("ascii", "abcdefgh"), ("unicode", "e\u{301}👩‍💻語")] {
        let mut b = EditorBuffer::with_text(&chunk.repeat((1 << 20) / chunk.len()));
        let end = b.len_chars();
        b.set_selection(end, end);
        ok &= measure(&format!("move_pair_1mib_{name}"), 2_000, || {
            b.move_cursor(Movement::Left, false);
            assert!(b.selection().head < end);
            b.move_cursor(Movement::Right, false);
            assert_eq!(black_box(b.selection().head), end);
        });
        ok &= measure(&format!("type_backspace_1mib_{name}"), 2_000, || {
            b.insert("λ");
            b.backspace();
            assert_eq!(black_box(b.len_chars()), end);
        });
    }
    let mut b = EditorBuffer::with_text(&"let a = 3;\r\n".repeat(128));
    for _ in 1..128 {
        b.add_cursor(AddCursor::Below);
    }
    ok &= measure("insert_undo_128_carets", 2_000, || {
        b.insert("let ");
        assert_eq!(black_box(b.selections().count()), 128);
        assert!(b.undo());
        assert_eq!(b.selections().count(), 128);
    });
    let mut source = "let x = 123456;\n".repeat(524288);
    source.push_str("🦀needle");
    let mut b = EditorBuffer::with_text(&source);
    ok &= measure("select_next_8mib", 2_000, || {
        b.set_selection(0, 3);
        b.add_cursor(AddCursor::NextMatch);
        assert_eq!(black_box(b.selection().range()), 16..19);
        assert_eq!(b.selections().count(), 2);
    });
    let snap = b.text_snapshot();
    ok &= measure("find_last_8mib", 25_000, || {
        let hit = snap.navigate_literal("needle", 0..0, false).unwrap();
        assert_eq!(black_box(hit.range.end), b.len_chars());
    });
    ok &= measure("snapshot_utf16_8mib", 1_000, || {
        let s = b.text_snapshot();
        let (line, col) = s.utf16_point(s.end_offset()).unwrap();
        assert_eq!(black_box(s.utf16_offset(line, col)), Some(b.len_chars()));
    });
    if std::env::var_os("ALE_ENFORCE_PERF").is_some() {
        assert!(ok, "p95 budget exceeded. See the measurements above.");
    }
}
