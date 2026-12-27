---
id: ps2
tipo: declaracion
capa: pieza
codigo: usuario/controladores-comun/ps2
depende_de: [controlador]
decisiones: [D-011, D-029]
errores: []
zonas_protegidas: []
---

# ps2

Lo que hablan los aparatos PS/2, sin el controlador que los conecta. La usa
[ctl-entrada-i8042](ctl-entrada-i8042.md). Investigación:
[I-082](../investigacion/externa/I-082.md).

## Qué hace y qué promete
- `teclado.rs`: juegos 1, 2 y 3 a usos de HID, con Pausa y las teclas de un solo
  golpe; descarta la repetición del aparato (la pone [entrada](entrada.md)).
- `raton.rs`: detección y paquetes del ratón de tres botones, el de rueda
  (IntelliMouse) y el de cinco botones y dos ruedas (Explorer).
- `tablas.rs`: generadas de las fuentes de la hoja I-082; no se editan a mano.
- `Protocolo` y `Detectar`: la interfaz para los paneles con protocolo propio;
  `en_rodajas` manda un byte como lo esperan varios fabricantes (E6 y cuatro E8).

- `synaptics`, `elantech` (v1 a v4), `alps` (v1 a v8), `cypress`, `sentelic`,
  `focaltech`, `lifebook` y `trackpoint`: los paneles y palancas con protocolo
  propio, sobre lo común de `panel.rs` (I-120).

## Se toca libremente
Agregar teclas a las tablas con su fuente.

## No tocar sin revisar
Las secuencias de detección de rueda (frecuencias 200, 100, 80 y 200, 200, 80):
son las que hacen cambiar de identificador al aparato.

## Lo que falta
- ALPS v9 (contesta E7 con 73 03 c8): no hay fuente de su formato; se rechaza
  diciéndolo.
- Lifebook y lo que depende del modelo esperan al nombre del equipo, que da
  [ctl-entrada-i8042](ctl-entrada-i8042.md); sin SMBIOS no se activan.
- Elan v4 con palanca.
- En los paneles que solo dan el recuadro de dos dedos, los demás se duplican.

## Pruebas
Sin pruebas automáticas.
