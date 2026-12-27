---
id: ctl-sonido-midi-serie
tipo: declaracion
capa: pieza
codigo: usuario/controladores/sonido/midi-serie
depende_de: [biblioteca, controlador]
decisiones: [D-011, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-sonido-midi-serie

Módulo de la familia `sonido` para el puerto MIDI MPU-401 en modo UART que
anuncia el ACPI (`PNPB006`). Lo usa [sonido](sonido.md). Investigación:
[I-113](../investigacion/externa/I-113.md).

## Qué hace y qué promete
Un puerto MIDI de entrada y salida. Con interrupción la usa; sin ella sondea con
el puerto abierto. Toda espera tiene plazo; manda como mucho 32 bytes por
llamada. Al despertar lo vuelve a poner en modo UART.

## Se toca libremente
Los plazos, la tanda y la cola.

## No tocar sin revisar
Ninguna zona protegida.

## Dónde tener más cuidado
Sondeando cada 100 ms una entrada continua pierde bytes; se anota al arrancar.

### Lo que falta
- Probarlo con hardware real.
- MPU-401 de tarjetas PCI (los de C-Media, ESS y otras, dentro de su propia
  tarjeta de sonido) y los que solo se declaran por ISA sin ACPI.

## Pruebas
Ninguna.
