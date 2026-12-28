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
- RTL2832U (32 identificadores) con R820T/R820T2, R828D, FC0012, FC0013, E4000, FC2580,
  TUA9001 o Si2157: DVB-T. Con un Si2168, MN88472, MN88473 o CXD2837ER al lado, también
  DVB-T2 y cable europeo.
- El R820T/R828D se calibra al encenderlo (cristal en el R828D, rechazo de imagen en
  todos); si la calibración falla se avisa y sigue sin ella.
- Siano SMS1xxx (Stellar, Nova, Pele, Rio): DVB-T, y en Nova, Rio y Pele, ISDB-T.
- em28xx con Si2168 y Si2157/Si2146: PCTV 292e y WinTV-soloHD, Terratec T2 Stick HD y
  WinTV-dualHD DVB (dos frontales a la vez): DVB-T, T2 y cable.
- em28xx con LGDT3306A y Si2157: WinTV-dualHD 01595 (dos frontales): ATSC y cable de
  América (QAM 64 y 256).
- em28xx con M88DS3103, TS2022 y A8293: PCTV 461e en sus tres revisiones: DVB-S y S2,
  con 13 o 18 V en la antena (subiendo por escalones), tono y órdenes DiSEqC.
- em28xx con TDA10071, CX24118A y A8293: PCTV 460e: DVB-S y S2, con tensión, tono y
  DiSEqC (2026-12-28, escrito, sin compilar ni probar).
- em28xx con CXD2820R y TDA18271HD (C1 o C2): PCTV nanoStick T2 290e: DVB-T, T2 y cable
  europeo. La C2 calibra sus filtros la primera vez que sintoniza (varios segundos) y
  corrige por temperatura; la C1, en cada canal (2026-12-28, escrito, sin compilar ni
  probar).
- El filtro de identificadores lo hace el aparato en el RTL2832U (hasta 32) y en Siano;
  en los em28xx llega todo.
- El firmware se pide por su nombre; si no está, el fallo dice cuál. Los de Si2168,
  Si2157/2158, MN8847x, M88DS3103 y TDA10071 no vienen en `linux-firmware`. El LGDT3306A y el
  CXD2837ER, el CXD2820R ni el TDA18271 piden.
- Ocho errores seguidos de lectura detienen el transporte y se avisa.
- Mando a distancia (2026-12-28, escrito, sin compilar ni probar): donde se sabe cuál trae
  el aparato, sus teclas salen como `Suceso::Tecla` con usos de HID, apretadas y sueltas.
  em28xx: el receptor del puente descifra (se lee cada 100 ms), con los mandos de PCTV
  (RC5), Hauppauge (RC5) y Terratec (NEC). RTL2832U: TerraTec Cinergy T Stick Black,
  Leadtek DTV2000DS Plus y Astrometa T2 (NEC, descifrado aquí de los pulsos, cada 200 ms).
  Ocho lecturas fallidas seguidas lo dejan y se avisa. Las tablas están en
  `mandotablas.rs`.

## Se toca libremente
Los textos del diario y de `describir`; las filas de placas de un chip ya manejado.

## No tocar sin revisar
- `rtltablas.rs`, `montagetablas.rs`, las secuencias de patillas de `em28xx.rs` y la carga
  de `siano.rs`: valores y orden.
- `silabs.rs`: las órdenes del Si2168 y del Si2157 y sus largos de respuesta.

## Dónde tener más cuidado
- El sintonizador cuelga del paso I²C del demodulador (RTL2832U y em28xx): se abre
  para hablarle y se cierra siempre, también tras un fallo.
- El paso del M88DS3103 dura una sola transferencia: se abre antes de cada una y la
  lectura no puede soltar el bus entre escribir el registro y leer.
- La tensión de la antena alimenta el LNB: al dormir se quita.
- En Siano las respuestas y el transporte salen por el mismo punto: con lecturas
  encoladas no se lee nada aparte.

## Pruebas
No hay pruebas automáticas ni máquina de prueba con estos aparatos.

## Lo que falta
- CXD2837ER: no corrige el desvío de portadora que mide (no se vuelve a sintonizar).
- LGDT3306A: sin tasa de errores de bit.
- M88DS3103: sin PLS ni elección de flujo en DVB-S2; los símbolos por segundo se piden
  (27,5 millones si no se dicen), no se buscan.
- TDA10071: sin tasa de errores de bit; el factor de caída de DVB-S2 se pide siempre de
  0,35 (los parámetros no lo dicen).
- CXD2820R: sin tasa de errores de bit ni potencia; no pasa solo de DVB-T a T2 si no
  engancha (se pide el sistema), y el amplificador de antena del 290e queda apagado.
- TDA18271: sin radio ni televisión analógica.
- Otras placas em28xx (las de DRX-K, ZL10353, LGDT3305, MxL692) y la parte analógica y de video de los em28xx.
- Otros sintonizadores de satélite y ATSC por USB que no son RTL2832U ni em28xx.
- Siano: CMMB, DAB/T-DMB, ATSC-M/H, FM, las tarjetas de datos de ZTE y ONDA, los GPIO
  (antena activa y luces) y los segmentos de 13 en los Nova (reciben uno).
- Mando a distancia: los Siano; los RTL2832U sin un mando conocido (no se elige uno a
  ciegas); elegir otro mapa que el que trae el aparato; despertar al equipo con él; las
  teclas de teletexto, `TIME` y `END`, que no tienen uso de HID.
- Potencia en dBm en RTL2832U y em28xx: solo relación señal/ruido y errores.
