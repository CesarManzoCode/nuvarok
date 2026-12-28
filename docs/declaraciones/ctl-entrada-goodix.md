---
id: ctl-entrada-goodix
tipo: declaracion
capa: pieza
codigo: usuario/controladores/entrada/goodix
depende_de: [biblioteca, controlador, tactil]
decisiones: [D-011, D-029, D-035]
errores: []
zonas_protegidas: []
---

# ctl-entrada-goodix

Módulo de la familia `entrada` ([entrada](entrada.md)): pantallas táctiles Goodix (GT9xx) por I²C. Investigación: [I-120](../investigacion/externa/I-120.md).

## Qué hace y qué promete
- Contactos, lápiz y teclas táctiles, con la configuración que ya tiene el chip.

## Lo que falta
- `dormir` contesta `NoSoportado`: para dormirlo hay que manejar su línea de
  interrupción como salida.
- No sube configuración ni firmware.

## Pruebas
Sin pruebas automáticas; no se ha probado con el aparato.
