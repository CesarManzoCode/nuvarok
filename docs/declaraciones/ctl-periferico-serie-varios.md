---
id: ctl-periferico-serie-varios
tipo: declaracion
capa: pieza
codigo: usuario/controladores/periferico/serie-varios
depende_de: [controlador, comun-periferico, biblioteca]
decisiones: [D-011, D-029, D-035, D-061]
errores: [E-314]
zonas_protegidas: []
---

# ctl-periferico-serie-varios

## Qué hace y qué promete

Los demás puentes serie USB con fuente conocida, uno por archivo: los ya programados
(`simple`), MCT U232, Belkin F5U103, ARK3116, Fintek F81232 y F81534A, Exar XR21 y
XR2280x, MosChip MCS7715/7720/7810/7820/7840, TI TUSB3410/5052 y Moxa UPort 11x0, Keyspan
(USA-18X a 49WG) y Keyspan PDA.
- El firmware de TI, Moxa y Keyspan se lee de disco (`ti_3410.fw`, `ti_5052.fw`,
  `ti_usb-v*-p*.fw`, `mts_*.fw`, `moxa/moxa-*.fw`, `keyspan/*.fw`, `keyspan_pda/*.fw`); tras
  subirlo el aparato vuelve a aparecer. Si falta el archivo, el fallo lo nombra.

Investigación: [I-109](../investigacion/externa/I-109.md).

## Se toca libremente
Reglas de identificadores.

## No tocar sin revisar
Ninguna zona protegida.

## Dónde tener más cuidado
- El 0103 es a la vez el USA-19 sin firmware y el PDA: los separa el fabricante.
- Los formatos que cada chip no hace dan `NoSoportado`.

### Lo que falta
- Nada se compiló ni se probó.
- Fintek F81532/F81534 que no son de la serie A.
- El puerto paralelo del MCS7715, el LED del MCS7810 y más de 115200 en los MCS77x0.
- Detalles del USA-49WG sin fuente clara.
- Sin módulo: oti6858, spcp8x5, upd78f0730, kl5kusb105, quatech2, ssu100, mxuport,
  io_edgeport, whiteheat, digi_acceleport.

## Pruebas
Ninguna propia.
