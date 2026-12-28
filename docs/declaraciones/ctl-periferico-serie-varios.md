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
(`simple`), MCT U232, Belkin F5U103, ARK3116, Fintek F81232, F81532/F81534 y F81534A, Exar
XR21 y XR2280x, MosChip MCS7715/7720/7810/7820/7840, TI TUSB3410/5052 y Moxa UPort 11x0,
Keyspan (USA-18X a 49WG) y Keyspan PDA, OTi-6858, Sunplus SPCP825 y SPCP8x5, Renesas
uPD78F0730, KLSI KL5KUSB105, Quatech (SSU-100 y los de 1 a 8 puertos de la segunda
generación), Moxa UPort 1200, 1400 y 1600 y las placas que hablan igual, ConnectTech
WhiteHEAT, Digi AccelePort USB-2 y USB-4, y Edgeport de Inside Out Networks (también los
EPiC de NCR y Axiohm).
- El MCS7715 da además su puerto paralelo, en modo compatible: manda, muestra las líneas de
  estado y reinicia. El MCS7810 enciende su indicador mientras el puerto está abierto.
- El firmware de TI, Moxa y Keyspan se lee de disco (`ti_3410.fw`, `ti_5052.fw`,
  `ti_usb-v*-p*.fw`, `mts_*.fw`, `moxa/moxa-*.fw`, `keyspan/*.fw`, `keyspan_pda/*.fw`,
  `whiteheat_loader.fw`, `whiteheat.fw`, `edgeport/down.fw`, `edgeport/down2.fw`). Donde el
  aparato no sirve sin él, el fallo nombra el archivo; los Moxa UPort 1200 a 1600 y los
  Edgeport siguen con el que traen y lo anotan en el diario.

Investigación: [I-109](../investigacion/externa/I-109.md).

## Se toca libremente
Reglas de identificadores.

## No tocar sin revisar
Ninguna zona protegida.

## Dónde tener más cuidado
- El 0103 es a la vez el USA-19 sin firmware y el PDA: los separa el fabricante.
- Los formatos que cada chip no hace dan `NoSoportado`.
- Los de un solo punto para varios puertos guardan su estado aparte y compartido; lo que se
  lee por el punto de otro puerto se le entrega con `repartir`.
- El 0x110a es de Moxa para tres cosas distintas (TI, MosChip y sus UPort): el producto
  decide.

### Lo que falta
- Nada se compiló ni se probó.
- Más de 115200 en los MCS77x0: la fuente marca su secuencia como que no funciona.
- Leer de vuelta por el puerto paralelo del MCS7715 (identificación, nibble y byte).
- Detalles del USA-49WG sin fuente clara.
- Edgeport con chips de TI (otro protocolo, `io_ti`), y actualizar la memoria de arranque de
  los Edgeport.
- Que el indicador del MCS7810 parpadee con la actividad.

## Pruebas
Ninguna propia.
