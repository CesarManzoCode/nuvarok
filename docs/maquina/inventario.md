# Inventario de la máquina de César

Nuvarok empieza en esta máquina ([D-012](../decisiones/D-012.md)). Datos leídos desde su Arch Linux el 2026-12-18, sin modificar nada;
el WiFi, la memoria y el sistema actual, puestos al día desde Nuvarok el 2026-12-31.

| Pieza | Modelo | Identificador PCI/USB |
|---|---|---|
| Procesador | AMD Ryzen 5 5600G with Radeon Graphics, 6 núcleos / 12 hilos, x86_64 | — |
| Tarjeta madre | ASUS PRIME A320M-K, chipset AMD A320 | — |
| Firmware | UEFI 2.70, American Megatrends, BIOS 6062 (2023-02-24). Secure Boot desactivado. TPM2 presente | — |
| Memoria | 16 GiB DDR4-3200, un solo módulo ([I-142](../investigacion/propia/I-142.md)) | — |
| Video | AMD Radeon Vega integrada (Cezanne) | `1002:1638` |
| Pantalla | HDMI, 1920×1080 | — |
| Disco | ADATA SU630, SSD SATA de 447 GiB | — |
| Controladores SATA | AMD A320 SATA (AHCI), AMD FCH SATA (AHCI) | `1022:43b8`, `1022:7901` |
| Controladores USB | AMD A320 USB 3.1 xHCI, 2× AMD Renoir/Cezanne USB 3.1 xHCI | `1022:43bc`, `1022:1639` |
| Teclado | Receptor inalámbrico Telink, USB | `248a:16ab` |
| Ratón | SINO WEALTH Wired Gaming Mouse, USB; ratón del receptor Telink | `258a:0051`, `248a:16ab` |
| Internet | Celular Samsung por USB (RNDIS) | `04e8:6864` |
| WiFi | Realtek RTL8188EUS por USB («802.11n NIC») | `0bda:8179` |
| Ethernet | Realtek RTL8111H Gigabit, sin cable conectado | `10ec:8168` |
| Audio | AMD Ryzen HD Audio; audio HDMI/DP | `1022:15e3`, `1002:1637` |
| Seguridad | AMD Platform Security Processor | `1022:15df` |
| Otros | SMBus FCH, puente LPC FCH, IOMMU AMD | `1022:790b`, `1022:790e`, `1022:1631` |

## Sistema actual
Desde el 2026-12-31 ([I-143](../investigacion/propia/I-143.md)):
- Nuvarok, único sistema del disco.
- Arranque: `sda1`, NUVAROK-ARRANQUE, 1,1 GiB.
- Sistema y personas: `sda2`, NUVAROK-SISTEMA, 446,1 GiB, ext4.
- Distribución de Linux: Arch, dentro de Nuvarok.

## Sistema anterior
Hasta el 2026-12-31, borrado al instalar Nuvarok en todo el disco:
- Arch Linux, kernel 7.3.8, cargador systemd-boot.
- Partición EFI: `sda1`, 1 GiB, FAT, montada en `/boot`.
- Raíz y `/home`: `sda2`, Btrfs.
