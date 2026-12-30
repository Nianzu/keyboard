AI GENERATED: Written with Claude (AI-assisted), per the keybo AI policy.

# Vendored crates (keybo fork)

`Cargo.toml` points at these copies through `[patch.crates-io]`:

* **RMK**: `rmk` 0.9.0, `rmk-config` 0.8.0 and `rmk-macro` 0.8.0 from crates.io, with seven small
  changes. `rmk-keybo-fork.patch` is the full diff.

With these, building needs only Rust: no libclang and no ARM C compiler.

## RMK

|  #  |   Crate   | Change                                                                                                      | Why |
| --- |    ---    |  ---                                                                                                        | --- |
| F2a | rmk-macro | Run `#[register_processor]` bodies after the keymap is built                                                | The LED task borrows `&keymap`, so Vial edits recolour keys |
| F2b | rmk-macro | `#[register_processor(run)]` mode: any `Runnable`                                                           | Our tasks wait on their own deadlines; RMK's `poll_interval` would wake at a fixed rate and cost power |
| F3  |    rmk    | `SplitMessage::User([u8; 16])` with `SplitUserTxEvent` / `SplitUserRxEvent`                                 | Key categories, LED settings and animations sent to the right half |
| F4  |    rmk    | `storage::read_user_data` / `write_user_data`: 16 slots of 32 bytes in RMK's storage                        | LED settings (slot 0) and the power log (slot 1) survive a reboot |
| F5  |    rmk    | Vial/VIA keycodes for `LightAction` (QMK `0x7800`-`0x7834`), both directions                                | Lighting keys show in Vial and can be assigned from it |
| F6  |    rmk    | `split::set_split_awake_latency(Option<u16>)`: lower peripheral latency on the BLE split link while typing  | Layer colours reach the right half within ~82 ms instead of ~232 ms; back to RMK's default when idle |
| F7  |    rmk    | `Cargo.toml`: no `trouble-host/security-p256-cortex-m4`                                                     | Bluetooth pairing uses trouble-host's pure-Rust P-256 instead of a C library, so no ARM C compiler is needed. Only used while pairing a computer |

Notes:

* New `StorageKey` / `StorageData` variants are appended at the end, so existing records keep
  their postcard tags.
* `SplitMessage::User` is appended after the other variants. Both halves must run the same
  firmware build (they always have to with RMK).
* The 16-byte payload fits one BLE write even at the 23-byte minimum ATT MTU.
* F2a, F2b and F3 are generic and could go upstream; if RMK takes them, they drop out of this list.

## Checking the fork

From an empty directory:

```bash
for c in rmk-0.9.0 rmk-config-0.8.0 rmk-macro-0.8.0; do
  curl -sL https://static.crates.io/crates/${c%-*}/$c.crate | tar xz
done
for c in rmk rmk-config rmk-macro; do mv $c-0.* $c; done
patch -p1 < path/to/vendor/rmk-keybo-fork.patch
diff -r rmk path/to/vendor/rmk   # same for the others. RMK: only .cargo_vcs_info.json differs.
                                 
```

To move to a newer RMK: vendor the new versions, re-apply the patch, and regenerate it with
`diff -ruN` against the pristine crates.
