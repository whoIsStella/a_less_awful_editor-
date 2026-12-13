;; Uppercase ASCII letters in place. Other UTF-8 bytes pass through unchanged.
(module
  (memory (export "memory") 1 1)
  (func (export "transform") (param $length i32) (result i32)
    (local $index i32)
    (local $byte i32)
    (block $done
      (loop $next
        (br_if $done (i32.ge_u (local.get $index) (local.get $length)))
        (local.set $byte (i32.load8_u (local.get $index)))
        (if (i32.lt_u (i32.sub (local.get $byte) (i32.const 97)) (i32.const 26))
          (then
            (i32.store8 (local.get $index) (i32.sub (local.get $byte) (i32.const 32)))))
        (local.set $index (i32.add (local.get $index) (i32.const 1)))
        (br $next)))
    (local.get $length)))
