# keybo RMK firmware

RMK 0.9 firmware for the keybo nRF52840 split keyboard (Raytac MDBT50Q-1MV2, 3x6 + 3 thumb keys per half).
The left half is the central (USB or Bluetooth to your computer); the right half is the peripheral.

Written with Claude (AI-assisted), per the keybo AI policy.

## Build

You need, once:

* Rust via rustup (`rust-toolchain.toml` adds the `thumbv7em-none-eabihf` target, `rust-src` and `llvm-tools`).
* `cargo install flip-link cargo-make` (`cargo make` installs the rest of its tools itself).

That is all: no libclang and no ARM C compiler. Nordic's Bluetooth bindings are stored instead
of generated, and Bluetooth pairing uses pure-Rust crypto (see `vendor/README.md`).

NOTE: cargo build without --release DOES NOT WORK, the central bin is too big I think
```bash
cargo build --release          # both halves
cargo make uf2 --release       # -> keybo-rmk-central.uf2, keybo-rmk-peripheral.uf2
# host tests (use your machine's target triple, see `rustc -vV`):
cargo test -p keybo-lighting --features rmk,build --target x86_64-unknown-linux-gnu
cargo test -p keybo-power --target x86_64-unknown-linux-gnu
```

## Flash

With the keybo UF2 bootloader on the board (the default `memory.x`):

1. Double-tap the reset button. A `KEYBO` drive appears.
2. Copy `keybo-rmk-central.uf2` to the left half, `keybo-rmk-peripheral.uf2` to the right half.

Flash **both halves** with the same build: the halves exchange LED data and must agree on it.

With the MCU-Link on J3 instead:

```bash
cargo run --release --bin central      # left half
cargo run --release --bin peripheral   # right half
```

For probe-only boards (no bootloader), switch `memory.x` to the commented "layout A" lines first.

RMK wipes its flash storage (Bluetooth pairings, the link between the halves, Vial edits) the first
time it runs a firmware whose RMK crate was compiled fresh. After flashing a new build, re-pair the
computer; the halves find each other again on their own.

RMK keeps the keymap in flash, so a changed keymap in `keyboard.toml` only applies while
`[storage] clear_layout = true`. Flash the left half once with it on, then set it back to `false`
(left on, every boot wipes Vial edits).

## Files

| File | What it is |
| --- | --- |
| `keyboard.toml` | RMK's config: pins, keymap (with `[aliases]` key names), split, power |
| `lighting.toml` | LED colours, animations, brightness and current cap |
| `vial.json` | Layout for the Vial app (matrix tester, live keymap edits over USB) |
| `memory.x` | Flash layout: app at 0x1000 under the UF2 bootloader |
| `src/central.rs`, `src/peripheral.rs` | Entry points: RMK generates the firmware from `keyboard.toml`; we add three tasks |
| `src/charger.rs` | Watches the charger pin (USB power present) |
| `src/led_task.rs` | RMK events in, LEDs out; settings saved in flash |
| `src/split_sync.rs` | Send queue for LED messages to the right half |
| `src/power_log.rs` | Power log task: saves it, prints it on USB |
| `src/shared.rs` | What the tasks tell each other |
| `src/sk6812.rs` | SK6812MINI-E driver (PWM0 on P0.06) and LED rail switch (LED_EN, P0.08) |
| `lighting/` | `keybo-lighting`: the LED engine and the `lighting.toml` reader (host-tested) |
| `power/` | `keybo-power`: the power log's counting and record format (host-tested) |
| `vendor/` | RMK with seven small hooks, and Nordic's Bluetooth bindings stored; see `vendor/README.md` |

## Layer 3 (hold both inner thumbs)

Key names are the `[aliases]` in `keyboard.toml`; Vial shows them as `User0`... and the QMK
lighting keycodes.

| Key | Action |
| --- | --- |
| `@bt_1`-`@bt_3` (left, top row) | Bluetooth profile 1-3. Tap = switch, hold 5 s = pair a new computer into it |
| `@bt_next` / `@bt_previous` | Next / previous profile |
| `@bt_forget` | Forget the computer on the current profile |
| `@usb_or_ble` | Switch output between USB and Bluetooth |
| `@relink_halves` | Hold 5 s: forget the other half and re-link |
| `@battery_gauge` (left, top row, 4th) | Each half lights its battery level on its keys |
| `@leds` (right, top row, inner) | LEDs on/off |
| `@brighter` / `@dimmer` | Brightness up / down in steps of 10 % |
| `@battery_saver` | Base layer dark; keys light only on other layers |
| `@led_test` | LED order test (see below); press again to leave |
| `Bootloader` (right, top row, outer) | Reboot into the UF2 bootloader |

## Lighting

Everything is in `lighting.toml` (commented there):

* **Key colours** come from what each key does (letter, number, symbol, modifier, navigation,
  editing, space, layer, system, user, function, media, mouse, other), read live from the keymap,
  so remapping a key in Vial recolours it within a second. The active layer is shown; `No` keys
  are dark; `_` keys show the layer below, dimmed. `[[layer_override]]` fixes colours on chosen
  keys of one layer.
* **Key-press glow**: a pressed key shows the glow colour and fades back after release.
* **Animations**: a left-to-right sweep across both halves on power-up and on waking; a wave
  from the inner edge outwards when a half is plugged in (on that half); a red wave on a half
  whose battery drops below the threshold (once, then again on each wake while low); and the
  battery gauge. Battery animations show even with the LEDs switched off or idle.
* **Power**: brightness is applied before gamma; a per-half current cap (150 mA default, 180 mA
  max for the 300 mA battery switch) scales the frame down; whenever a frame is all black the
  TPS63802 rail is switched off, so dark LEDs cost nothing. LEDs go dark after `idle_timeout_s`
  without a key press and when RMK sleeps. While idle or asleep the LED task has no timers.

The lighting keys change the settings at runtime; the left half saves them 3 s after the last
change and sends them to the right half. Changing `lighting.toml` and re-flashing replaces the
saved values with the file's. A mistake in `lighting.toml` stops the build with a message naming
the option.

The battery % comes from RMK's reading of the battery voltage, which is rough. On USB power that
reading is the charger's, so the gauge then shows the level from before it was plugged in.

### Split link speed

RMK lets the right half skip up to 30 link events (~232 ms) when it has nothing to send, so
messages from the left half (layer changes, lighting) can arrive late, while keys from the right
half always go out at once. While keys are in use and the LEDs are on, the left half asks for
`active_link_latency` (2: worst ~22 ms) and goes back to RMK's 30 when the LEDs go idle or are
turned off. RMK measured ~38 uA vs ~72 uA on the right half for 30 vs 10; extrapolating, 2 costs
roughly 0.2 mA while you type, small next to the LEDs (each draws ~1 mA just being on), and
nothing while idle or asleep. Set it to 30 to turn this off.

### Check the LED order once

`led_chain` lists the LEDs in PCB order (D1, D2, ...). The default is taken from the placement
script and has not been checked on a board. Press `@led_test`: a red dot walks the chain in
order, and the key you hold lights white at the LED the firmware thinks is under it. If the
wrong LED lights, fix the order in `led_chain` (it applies to both halves; the right half is
mirrored automatically). Press the key again to leave the test.

## Power log

Each half counts, for the time on battery since it was last unplugged (a **run**): time
asleep, idle (LEDs timed out) and typing, time with the LEDs on and their estimated current,
key presses, and the battery voltage at the start and its lowest. It also counts boots, crashes
(watchdog or CPU lockup resets) and charges over its lifetime. The totals are saved in flash
every 10 minutes and at every plug-in, so they survive a flat battery. They live in RMK's
storage, so they start again from zero whenever RMK clears it: the first boot of a build that
recompiled RMK (see Flash), the same moment you re-pair the computer.

The board has no current sensor: the log measures **time and voltage, not current**. The LED
current is estimated from the colours sent to the LEDs.

### Reading it

Plug a half into a computer with USB. It shows up as a serial port and prints one line every
10 seconds (RMK's own log lines appear in between):

```
[   12345ms INFO ] keybo-power half=left on_usb=yes boots=4 crashes=0 charges=3 run_on_s=10800 run_asleep_s=0 run_idle_s=0 run_typing_s=10800 run_leds_s=10800 run_led_ma=95 run_keys=0 mv_start=4170 mv_min=3405 mv_now=0
```

* Linux: `cat /dev/ttyACM0 | grep keybo-power` (add yourself to the `dialout` group if it says permission denied)
* macOS: `cat /dev/cu.usbmodem* | grep keybo-power`
* Windows: open the new COM port (Device Manager, "Ports") in PuTTY or any serial terminal.

To keep a file: `cat /dev/ttyACM0 | grep --line-buffered keybo-power > left.txt`, then Ctrl-C
after a line or two. The right half has its own port: plug it in on its own.

The `run_` numbers are the run that ended when you plugged in; they stay the same while it is on
USB. Unplugging starts a new run.

### Getting battery-life numbers

* **LEDs on**: charge fully, unplug, switch the LEDs to the brightness to test, and keep them
  lit (type now and then, or set `idle_timeout_s = 0`). When the half dies, plug it in and read
  `run_on_s`: that is the tested time for that brightness. Saving stops below 3.4 V to protect
  RMK's storage, so the last few minutes are not counted.
* **Asleep and typing without LEDs**: these draw tens of uA to a few mA, so a run-down takes
  weeks. Measure the current with a meter in series with the battery (a Nordic PPK2, or a
  multimeter on its uA range) while the half sits in that state, then:
  hours = 300 mAh x 0.9 / measured mA.
* **Everyday use**: a normal run's `run_asleep_s` / `run_idle_s` / `run_typing_s` / `run_leds_s`
  show how your own use splits between the states, to combine the numbers above.

### Asking a customer for a log

1. Plug the half that has the problem into the computer with a USB cable.
2. Open the serial port as above (on Windows: PuTTY, "Serial", the new COM port).
3. Copy a few `keybo-power` lines into an email (both halves if you can, one at a time).

`crashes` above 0 means that half reset itself; `boots` much higher than `charges` means it is
being switched off and on, or resetting.
