---
id: controladores-i2c
tipo: declaracion
capa: pieza
codigo: [usuario/controladores/buses/i2c-designware, usuario/controladores/buses/i2c-amd-mp2, usuario/controladores/buses/smbus-intel, usuario/controladores/buses/smbus-piix4, usuario/controladores/buses/smbus-nvidia, usuario/controladores-comun/buses, usuario/controlador/src/buses/concesion.rs]
depende_de: [controlador, biblioteca, paquete-controladores]
decisiones: [D-011, D-029, D-031, D-035]
errores: []
zonas_protegidas:
  - ruta: usuario/controladores-comun/buses/src/smbus.rs#Proteccion
    huella: ""
    motivo: "Impide escribir en memorias SPD y reguladores de voltaje."
  - ruta: usuario/controladores/buses/smbus-piix4/src/main.rs#iniciar
    huella: ""
    motivo: "Decide la protección y toca puertos del chipset que el servicio concede."
---

# controladores-i2c

## Qué hace y qué promete
Buses I²C y SMBus como `BusI2c`:
- `i2c-designware`: Intel LPSS por PCI (Sunrise Point a Panther Lake, 190 identificadores) y por ACPI (Bay Trail, Cherry Trail, Haswell, Broadwell), AMD por ACPI (`AMD0010`, `AMDI0010`). Tiempos por reloj de entrada o `SSCN`/`FMCN`/`FPCN`/`HSCN`; 10 bits, alta velocidad si el bloque la trae; el aborto da su causa; recupera un bus con SDA sujeta.
- `smbus-intel`: i801 de ICH en adelante, bloques byte a byte y bloque I²C, semáforo `INUSE`.
- `smbus-piix4`: FCH de AMD y Hygon, SB de ATI, PIIX4, ServerWorks y VIA, con sus salidas y el controlador auxiliar.
- `smbus-nvidia`: nForce con sus dos controladores.
- `i2c-amd-mp2`: los dos buses del MP2 (`1022:15e6`), hasta 4095 bytes por mensaje.
- `comun-buses`: la capa SMBus (traducción de tramos a operaciones) y la protección: en el FCH de AMD/Hygon/ATI **no se escribe nada**; en los demás SMBus no se escribe en 0x18–0x1f, 0x30–0x37 ni 0x48–0x5f.
- `buses::concesion`: los SMBus del chipset usan puertos que no son de un BAR. El servicio entrega `AparatoModulo::Otro { bus: "pci-puertos", conexion: Box<PciConcedido> }`, elegido con `Regla::otro("pci-puertos", "vvvv:dddd")`.

## Se toca libremente
Textos, diario y listas de identificadores con su perfil.

## No tocar sin revisar
`Proteccion` y la elección de protección de cada módulo: una escritura equivocada en la placa no se deshace.

## Dónde tener más cuidado
El selector de salida del FCH se repone tras cada transacción. En DesignWare, apagar el bloque exige abortar antes si retiene el bus.

## Lo que falta
- El servicio no concede aún `pci-puertos`: sin eso `smbus-piix4` responde `NoSoportado`.
- `AMDI0019` (bus compartido con el PSP): `NoSoportado`; el módulo no alcanza el buzón del PSP. Bay Trail con `_SEM`: `NoSoportado`.
- LPSS por PCI no lee `SSCN` y demás (no tiene su aparato ACPI): usa los tiempos del perfil. DesignWare por PCI sondea.
- SMBus: sin PEC ni llamada de proceso (el trait no los tiene), sin `SMBALERT`/host notify, sin comprobar choque de puertos con el ACPI. Los nForce que dan su base fuera de un BAR: `NoSoportado`.
- MP2: sin 10 bits y sin reinicio entre mensajes (cada uno acaba en parada).
- Sin módulo: SiS (sin documentación pública), AMD 756/8111, AMD ASF (solo escribe y en el bus de las SPD) y el I²C de SFH-MP2 (sin fuente pública).

## Pruebas
Sin ejecutar ni compilar todavía (2026-12-25): no hay pruebas automáticas ni se ha probado en ninguna máquina. Fuentes y datos: I-066.
