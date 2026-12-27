---
id: ctl-camara-int3472
tipo: declaracion
capa: pieza
codigo: usuario/controladores/camara/int3472
depende_de: [controlador, camara, acpi, buses, controladores-gpio, controladores-i2c]
decisiones: [D-011, D-029, D-035]
errores: [E-314]
zonas_protegidas:
  - ruta: usuario/controladores/camara/int3472/src/tps68470.rs#PERFILES
    huella: ""
    motivo: "Voltajes y líneas de cada sensor. Un voltaje equivocado puede dañar el sensor."
  - ruta: usuario/controladores/camara/int3472/src/discreta.rs#encender
    huella: ""
    motivo: "Orden y esperas de alimentación, reloj y reinicio que pide un sensor."
---

# ctl-camara-int3472

Módulo de la familia `camara` que da energía, reloj y luz a los sensores de los portátiles
con procesador de imagen de Intel (aparato `INT3472` del ACPI).
Investigación: [I-107](../investigacion/externa/I-107.md).

## Qué hace y qué promete
- Es una `EnergiaSensor`: su ruta es la que el sensor nombra en `_DEP`.
- Forma discreta (`CLDB` tipo 1): cada línea GPIO según su `_DSM`; reloj por línea o por
  `_DSM` a 19,2 o 24 MHz (el selector de 24 MHz depende del procesador); luz de privacidad
  e iluminador infrarrojo mientras se captura.
- Forma TPS68470 (`CLDB` tipo 2, por I²C): reinicio por programa, PLL a 19,2, 20 o 24 MHz,
  alimentaciones y líneas según el `_HID` del sensor.
- Todo queda apagado al abrir, al suspender y si encender falla a medias.

## Se toca libremente
Los textos del diario y de `describir`.

## No tocar sin revisar
- `tps68470.rs#PERFILES`: voltajes por sensor.
- `discreta.rs#encender`: orden y esperas.

## Dónde tener más cuidado
- El nivel «encendido» de cada línea viene de su `_DSM`, no de una polaridad supuesta.
- Un sensor sin perfil en el TPS68470 se rechaza: no se prueban voltajes.

## Pruebas
No hay pruebas automáticas ni máquina de prueba con este aparato.

## Lo que falta
- TPS68470 en tablas sin `CLDB` (ChromeOS): error claro.
- El cableado del TPS68470 se deduce del `_HID` del sensor porque los módulos no ven la
  identidad de la placa (SMBIOS); una placa con el mismo sensor cableado de otro modo no
  andaría.
- El iluminador infrarrojo y la luz de privacidad del TPS68470 no se conocen.
