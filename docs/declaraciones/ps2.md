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

## Se toca libremente
Agregar teclas a las tablas con su fuente.

## No tocar sin revisar
Las secuencias de detección de rueda (frecuencias 200, 100, 80 y 200, 200, 80):
son las que hacen cambiar de identificador al aparato.

## Lo que falta
Los protocolos de Synaptics, Elan y ALPS: sin ellos esos paneles se ven como
ratón.

## Pruebas
Sin pruebas automáticas.
