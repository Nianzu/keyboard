# keybo nRF52840 — schematic rev 0.1

One schematic and PCB for both halves. The firmware tells left from right using the `HAND` solder jumper (JP1).

Open `keybo_nrf.kicad_pro` in KiCad. The files are saved in KiCad 7 format, so KiCad 10 will offer to upgrade them on first save.
The custom symbols and footprints are bundled in `lib/` and registered in the project library tables. The footprints come from the v0.4 project.

| Sheet | Contents |
|---|---|
| Power | USB-C + USBLC6 ESD, LM66100 reverse blocking, J6 magnetic link (PTC + TVS), BQ24232 charger, battery + switch, test points |
| MCU | Raytac MDBT50Q-1MV2, REG0 inductor, 32.768 kHz crystal, Tag-Connect SWD, reset, status LED, HAND jumper |
| Keys and LEDs | TPS22917 switch for the LED rail, SN74LV1T125 level shifter, 21 × SK6812MINI-E, 21 direct-pin Choc hot-swap keys |

## What changed from v0.4

| v0.4 (ESP32-S3) | rev 0.1 (nRF52840) | Why |
|---|---|---|
| ESP32-S3-WROOM-1, Wi-Fi radio on all the time (ESP-NOW) | MDBT50Q-1MV2 (nRF52840, pre-certified module) | BLE averages hundreds of µA while typing and a few µA idle, versus tens of mA for Wi-Fi |
| MPM3810 3.3 V buck | nRF52840 internal REG0 DC/DC (VDDH = VSYS → VDD 3.3 V) | One less IC, and no regulator quiescent current |
| LEDs always powered | TPS22917 cuts VLED | SK6812s draw about 1 mA each even when dark: ~21 mA, enough to drain 300 mAh in about 14 h on its own |
| 100k/100k battery divider | SAADC internal VDDHDIV5 channel | Removes a constant 21 µA drain |
| Keys to 3.3 V with pull-downs, polled every 5 ms | Keys to GND with internal pull-ups, interrupt (GPIOTE) driven | No scan loop; a key press wakes the chip from sleep or System OFF |
| J6 pin 1 tied straight to VBUS | J6 → PTC → VIN_CHG; LM66100 between USB-C VBUS and VIN_CHG | The other half can charge this one, but can't push power back out of this half's USB-C port. The nRF's VBUS pin only sees its own USB-C, so only the half plugged into the computer starts USB |
| AHCT125 at 4.4 V (outside its 4.5–5.5 V rating) | SN74LV1T125 powered from VLED | Within rating across the whole battery range |
| BQ24232 ILIM pin left floating | ILIM 3.09k (495 mA), ISET 5.76k (151 mA) | Every charger pin has a defined state |

## Firmware checklist (embassy-nrf / RMK)
1. **REG0 voltage.** `UICR.REGOUT0` defaults to 1.8 V in high-voltage mode. Set `config.dcdc.reg0_voltage = Some(Reg0Voltage::_3V3)`, `reg0 = true`, `reg1 = true`.
2. **Low-frequency clock.** Set `config.lfclk_source = LfclkSource::ExternalXtal`.
3. **Keys.** Use `Pull::Up`; a press reads low. Wait on edges instead of polling.
4. **LED power.** `LED_EN` (P0.08) high powers the LEDs. Keep `LED_DIN` (P0.06) low whenever the LEDs are off. Turn the LEDs off below about 3.5 V battery.
5. **External power.** `PGOOD_N` (P0.26, pull-up) low means power is present on either half. USB host presence comes from the nRF's `USBREGSTATUS.VBUSDETECT`.
6. **HAND jumper.** Read `HAND` (P0.07) once at boot with the pull-up on, then turn the pull-up off. Leaving it on with the jumper closed draws about 250 µA.

## Before ordering
- Run ERC and the footprint assignment check in KiCad 10. I checked connectivity against the netlist with a script, but KiCad 10's ERC hasn't been run.
- LCSC numbers are filled in only where I checked them against LCSC's own product pages. The rest have MPNs only.
- Follow Raytac's antenna keep-out: module at the board edge, no copper under the antenna.
- JST-PH battery polarity differs between vendors. Use a protected cell.
