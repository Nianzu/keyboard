/* AI GENERATED */
MEMORY
{
  /* NOTE 1 K = 1 KiB = 1024 bytes */
  /* keybo with the Adafruit UF2 bootloader (layout B):
       0x00000-0x00FFF  MBR
       0x01000-0x9FFFF  firmware (636K; the linker refuses anything bigger)
       0xA0000-0xBFFFF  RMK storage (keymap, pairings, lighting settings)
       0xC0000-0xF3FFF  battery history log (keyboard.toml [power_log])
       0xF4000-         UF2 bootloader */
  FLASH : ORIGIN = 0x00001000, LENGTH = 636K
  RAM : ORIGIN = 0x20000008, LENGTH = 255K

  /* keybo without a bootloader (layout A, flash with the probe only): */
  /* FLASH : ORIGIN = 0x00000000, LENGTH = 640K   (same map, without the bootloader) */
  /* RAM : ORIGIN = 0x20000000, LENGTH = 256K */
}
