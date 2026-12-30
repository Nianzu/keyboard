# AI GENERATED
# Lighting editor: plan (not built yet)

Written with Claude (AI-assisted), per the keybo AI policy.

Today the LEDs are set in `lighting.toml` and adjusted with the layer-3 keys. This is how an
app or web editor could be added later without changing the engine.

## What is already in place

* **One settings block.** `keybo_lighting::Settings` (2 bytes: on/off, brightness, battery
  saver) is the only runtime state. It has a byte format, is saved in flash (`write_user_data`
  slot 0) and synced to the right half. An editor only needs to read and write this block.
* **Config hash.** Every build carries a hash of its lighting config. Saved settings from
  another config are ignored, so a reflash with a new `lighting.toml` always wins.
* **Spare storage.** User data slots 2-15 (32 bytes each) are unused; slot 1 is the power log.
* **Hook point.** RMK's VIA handler (`vendor/rmk/src/host/via/mod.rs`, `CustomSetValue`,
  `CustomGetValue`, `CustomSave`) currently logs "not supported". That is where an editor's
  messages arrive over USB (and over BLE through the Vial/VIA HID channel).

## Step 1: Vial / VIA brightness control (small)

1. Fork hook: publish `HostCustomValueEvent { channel, id, data: [u8; 28] }` from those three
   handlers, and let a subscriber answer `CustomGetValue` through a `Signal` with a short
   timeout. Same pattern as F3/F4 (see `vendor/README.md`); upstreamable.
2. LED task: map ids to the settings fields and save on `CustomSave`.
3. `vial.json` already declares `"lighting": "qmk_backlight_rgblight"` (so Vial lists the
   lighting keycodes); its Lighting tab then starts working for brightness and on/off.

## Step 2: colours from an editor (larger)

* **Runtime colour table.** The class colours and layer overrides are compile-time today. A
  runtime copy in flash (16 classes x 3 bytes fits two user-data slots), used when present and
  valid for the current config hash, with a "reset to lighting.toml" command.
* **Page.** WebHID, one static page: the keyboard drawn from `[layout] map`, a colour picker
  per class, click keys to build overrides. Export writes a `lighting.toml` to keep in the
  repo, so the file stays the source of truth.
* **Right half.** It would need the colour table too: one more sync message type.
