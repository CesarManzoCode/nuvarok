---
id: ctl-camara-sensor
tipo: declaracion
capa: pieza
codigo: usuario/controladores/camara/sensor
depende_de: [controlador, camara, sensores-camara, acpi, buses, controladores-i2c]
decisiones: [D-011, D-029, D-035]
errores: [E-314]
zonas_protegidas: []
---

# ctl-camara-sensor

Módulo de la familia `camara` de los sensores de imagen por I²C de los portátiles con
receptor CSI-2 dentro del procesador. Los registros están en
[sensores-camara](sensores-camara.md). Investigación:
[I-107](../investigacion/externa/I-107.md).

## Qué hace y qué promete
- Se elige por el `_HID` (o `_CID`) del sensor.
- Lee de `SSDB` el puerto CSI-2, los carriles, la rotación y el reloj; de `_PLD` en qué cara
  está; de `_DEP` quién lo alimenta. No toca el sensor hasta que se captura.
- Al suspender apaga la transmisión.

## Se toca libremente
Los textos del diario.

## No tocar sin revisar
Sin zonas protegidas propias.

## Dónde tener más cuidado
La pareja sensor–energía se arma por las rutas de `_DEP`, sin los guiones bajos de relleno.

## Pruebas
No hay pruebas automáticas ni máquina de prueba con estos sensores.

## Lo que falta
- Tablas del ACPI hechas para ChromeOS (sin `SSDB`): error claro.
- Máquinas que montan el sensor al revés sin decirlo en `SSDB`: la imagen sale volteada.
