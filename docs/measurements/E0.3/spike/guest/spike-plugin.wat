;; Minimal WebAssembly Component Model guest implementing `omnia:spike@0.1.0/spike-plugin`.
;; Compiled to `spike-plugin.wasm` via the `wat` crate (see `docs/measurements/E0.3/encode-guest/`).
(component
  ;; Import the host `omnia:spike/doc-read@0.1.0` interface.
  (import "omnia:spike/doc-read@0.1.0"
    (instance $doc-read
      (export "revision" (func (result u64)))
      (export "part-count" (func (result u32)))
    )
  )

  ;; Lower host imports into core WebAssembly functions.
  (core func $host-revision (canon lower (func $doc-read "revision")))
  (core func $host-part-count (canon lower (func $doc-read "part-count")))

  ;; Core module implementing `run-command`, `spin-forever`, and a bounded bump `cabi_realloc`.
  (core module $core
    (import "env" "revision" (func $revision (result i64)))
    (import "env" "part-count" (func $part_count (result i32)))

    ;; Single 64 KiB linear memory page:
    ;;   0..16      : Canonical ABI return area for `result<string, string>` (tag, ptr, len)
    ;;   64..1024   : Fixed reply formatting buffer
    ;;   1024..65536: Bounded ring/bump arena for incoming string parameters (`cabi_realloc`)
    (memory (export "memory") 1 16)

    (global $bump (mut i32) (i32.const 1024))

    ;; Static reply prefix/suffix template pieces stored at offset 64..128.
    ;; Reply format (fixed 48 bytes):
    ;;   {"ok":true,"rev":0000000000000000,"n":00000000}  (47 bytes)
    ;; Actually let's compute exact length:
    ;;   {"ok":true,"rev":   -> 17 bytes (offset 64..81)
    ;;   16 hex digits       -> 16 bytes (offset 81..97)
    ;;   ,"n":               ->  5 bytes (offset 97..102)
    ;;   8 hex digits        ->  8 bytes (offset 102..110)
    ;;   ,"c":               ->  5 bytes (offset 110..115)
    ;;   8 hex digits        ->  8 bytes (offset 115..123)
    ;;   }                   ->  1 byte  (offset 123..124)
    ;; Total = 60 bytes (64..124).
    (data (i32.const 64) "{\"ok\":true,\"rev\":0000000000000000,\"n\":00000000,\"c\":00000000}")

    ;; Helper: write 1 hex nibble (0..15) as ASCII byte at `$dst`.
    (func $write_nibble (param $dst i32) (param $nib i32)
      (local $b i32)
      (if (i32.lt_u (local.get $nib) (i32.const 10))
        (then (local.set $b (i32.add (i32.const 48) (local.get $nib))))
        (else (local.set $b (i32.add (i32.const 87) (local.get $nib))))
      )
      (i32.store8 (local.get $dst) (local.get $b))
    )

    ;; Write 8 hex digits of a u32 starting at `$dst`.
    (func $write_hex32 (param $dst i32) (param $val i32)
      (local $i i32)
      (local $shift i32)
      (local.set $i (i32.const 0))
      (loop $lp
        (local.set $shift (i32.mul (i32.sub (i32.const 7) (local.get $i)) (i32.const 4)))
        (call $write_nibble
          (i32.add (local.get $dst) (local.get $i))
          (i32.and (i32.shr_u (local.get $val) (local.get $shift)) (i32.const 15))
        )
        (local.set $i (i32.add (local.get $i) (i32.const 1)))
        (br_if $lp (i32.lt_u (local.get $i) (i32.const 8)))
      )
    )

    ;; Write 16 hex digits of a u64 starting at `$dst`.
    (func $write_hex64 (param $dst i32) (param $val i64)
      (call $write_hex32
        (local.get $dst)
        (i32.wrap_i64 (i64.shr_u (local.get $val) (i64.const 32)))
      )
      (call $write_hex32
        (i32.add (local.get $dst) (i32.const 8))
        (i32.wrap_i64 (local.get $val))
      )
    )

    ;; Canonical ABI allocator: aligns and allocates within 1024..65536, wrapping cleanly
    ;; so repeated calls stay within a single 64 KiB page.
    (func (export "cabi_realloc")
      (param $old_ptr i32) (param $old_size i32) (param $align i32) (param $new_size i32)
      (result i32)
      (local $ptr i32)
      (local $mask i32)
      (local $end i32)
      (local.set $mask (i32.sub (local.get $align) (i32.const 1)))
      (local.set $ptr (i32.and (i32.add (global.get $bump) (local.get $mask)) (i32.xor (local.get $mask) (i32.const -1))))
      (local.set $end (i32.add (local.get $ptr) (local.get $new_size)))
      (if (i32.gt_u (local.get $end) (i32.const 65536))
        (then
          (local.set $ptr (i32.const 1024))
          (local.set $end (i32.add (local.get $ptr) (local.get $new_size)))
        )
      )
      (global.set $bump (local.get $end))
      (local.get $ptr)
    )

    ;; `run-command(command-id: string, args-json: string) -> result<string, string>`
    ;; Calls both host `doc-read` imports, folds incoming bytes into a checksum, writes the
    ;; JSON response at 64..124, populates return struct at 0..12, and returns 0.
    (func (export "run-command")
      (param $cmd_ptr i32) (param $cmd_len i32)
      (param $args_ptr i32) (param $args_len i32)
      (result i32)
      (local $rev i64)
      (local $parts i32)
      (local $acc i32)
      (local $i i32)

      (local.set $rev (call $revision))
      (local.set $parts (call $part_count))

      ;; Simple FNV-1a-like fold over command-id and args-json bytes so both parameters are read.
      (local.set $acc (i32.const 2166136261))
      (local.set $i (i32.const 0))
      (block $done_cmd
        (loop $lp_cmd
          (br_if $done_cmd (i32.ge_u (local.get $i) (local.get $cmd_len)))
          (local.set $acc
            (i32.mul
              (i32.xor (local.get $acc) (i32.load8_u (i32.add (local.get $cmd_ptr) (local.get $i))))
              (i32.const 16777619)
            )
          )
          (local.set $i (i32.add (local.get $i) (i32.const 1)))
          (br $lp_cmd)
        )
      )
      (local.set $i (i32.const 0))
      (block $done_args
        (loop $lp_args
          (br_if $done_args (i32.ge_u (local.get $i) (local.get $args_len)))
          (local.set $acc
            (i32.mul
              (i32.xor (local.get $acc) (i32.load8_u (i32.add (local.get $args_ptr) (local.get $i))))
              (i32.const 16777619)
            )
          )
          (local.set $i (i32.add (local.get $i) (i32.const 1)))
          (br $lp_args)
        )
      )

      ;; Format hex fields into the 60-byte JSON reply at 64..124.
      (call $write_hex64 (i32.const 81) (local.get $rev))
      (call $write_hex32 (i32.const 102) (local.get $parts))
      (call $write_hex32 (i32.const 115) (local.get $acc))

      ;; Write `result::ok(string)` into return area at 0..12: tag=0, ptr=64, len=60.
      (i32.store (i32.const 0) (i32.const 0))
      (i32.store (i32.const 4) (i32.const 64))
      (i32.store (i32.const 8) (i32.const 60))

      ;; Reset bump allocator for next call (input strings already consumed).
      (global.set $bump (i32.const 1024))
      (i32.const 0)
    )

    ;; `spin-forever() -> u32`: infinite loop for testing `EK5` / `EB9` epoch interruption.
    (func (export "spin-forever") (result i32)
      (local $i i32)
      (loop $spin
        (local.set $i (i32.add (local.get $i) (i32.const 1)))
        (br $spin)
      )
      (local.get $i)
    )
  )

  ;; Instantiate core module with lowered host imports.
  (core instance $env
    (export "revision" (func $host-revision))
    (export "part-count" (func $host-part-count))
  )
  (core instance $inst (instantiate $core (with "env" (instance $env))))

  ;; Lift core exports to Component Model WIT exports.
  (func $run-command-lifted
    (param "command-id" string)
    (param "args-json" string)
    (result (result string (error string)))
    (canon lift
      (core func $inst "run-command")
      (memory (core memory $inst "memory"))
      (realloc (core func $inst "cabi_realloc"))
    )
  )

  (func $spin-forever-lifted
    (result u32)
    (canon lift (core func $inst "spin-forever"))
  )

  (export "run-command" (func $run-command-lifted))
  (export "spin-forever" (func $spin-forever-lifted))
)
