---
id: ctl-camara-tv-usb
tipo: declaracion
capa: pieza
codigo: usuario/controladores/camara/tv-usb
depende_de: [controlador, camara, usb]
decisiones: [D-011, D-029, D-035]
errores: [E-314]
zonas_protegidas:
  - ruta: usuario/controladores/camara/tv-usb/src/rtltablas.rs
    huella: ""
    motivo: "Valores del demodulador del RTL2832U y sus filtros de ancho de canal."
  - ruta: usuario/controladores/camara/tv-usb/src/siano.rs#cargar
    huella: ""
    motivo: "Secuencia de carga del firmware de Siano."
---

# ctl-camara-tv-usb

Módulo de la familia `camara`: los sintonizadores de TV por USB. Investigación:
[I-107](../investigacion/externa/I-107.md).

## Qué hace y qué promete
- Es un `Sintonizador`; entrega el transporte en `Suceso::Ts`, tal como llega.
- RTL2832U (32 identificadores) con R820T/R820T2, R828D, FC0012, FC0013 o Si2157:
  DVB-T. Con un Si2168 al lado, también DVB-T2 y cable europeo.
- Siano SMS1xxx (Stellar, Nova, Pele, Rio): DVB-T, y en Nova, Rio y Pele, ISDB-T.
- em28xx con Si2168 y Si2157/Si2146: PCTV 292e y WinTV-soloHD, Terratec T2 Stick HD y
  WinTV-dualHD DVB (dos frontales a la vez): DVB-T, T2 y cable.
- El filtro de identificadores lo hace el aparato en el RTL2832U (hasta 32) y en Siano;
  en los em28xx llega todo.
- El firmware se pide por su nombre; si no está, el fallo dice cuál. Los de Si2168 y
  Si2157/2158 no vienen en `linux-firmware`.
- Ocho errores seguidos de lectura detienen el transporte y se avisa.

## Se toca libremente
Los textos del diario y de `describir`; las filas de placas de un chip ya manejado.

## No tocar sin revisar
- `rtltablas.rs`, las secuencias de patillas de `em28xx.rs` y la carga de `siano.rs`:
  valores y orden.
- `silabs.rs`: las órdenes del Si2168 y del Si2157 y sus largos de respuesta.

## Dónde tener más cuidado
- El sintonizador cuelga del paso I²C del demodulador (RTL2832U y em28xx): se abre
  para hablarle y se cierra siempre, también tras un fallo.
- En Siano las respuestas y el transporte salen por el mismo punto: con lecturas
  encoladas no se lee nada aparte.

## Pruebas
No hay pruebas automáticas ni máquina de prueba con estos aparatos.

## Lo que falta
- Sintonizadores E4000, FC2580 y TUA9001 en el RTL2832U: se rechazan por su nombre.
- Demoduladores MN88472, MN88473 y CXD2837ER de los sticks con R828D: quedan en DVB-T.
- R820T: sin calibrar el rechazo de imagen ni medir el cristal (se usan 0 pF).
- Satélite (DVB-S/S2) y ATSC: ningún demodulador de esos está manejado, ni LNB ni DiSEqC.
- Otras placas em28xx (LGDT3306A, DRX-K, CXD2820R, M88DS3103, TDA10071, ZL10353) y la
  parte analógica y de video de los em28xx.
- Siano: CMMB, DAB/T-DMB, ATSC-M/H, FM, las tarjetas de datos de ZTE y ONDA, los GPIO
  (antena activa y luces) y los segmentos de 13 en los Nova (reciben uno).
- El control remoto infrarrojo de estos aparatos.
- Potencia en dBm en RTL2832U y em28xx: solo relación señal/ruido y errores.
