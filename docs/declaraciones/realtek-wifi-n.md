---
id: realtek-wifi-n
tipo: declaracion
capa: pieza
codigo: usuario/controladores-comun/realtek-wifi-n
depende_de: [controlador, biblioteca, realtek-wifi]
decisiones: [D-011, D-017, D-029, D-035, D-054]
errores: [E-314, E-438, E-439, E-440, E-441, E-444, E-449]
zonas_protegidas: []
---

# realtek-wifi-n

## Qué hace y qué promete
Lo común de los WiFi Realtek 802.11n de 2,4 GHz (8188C/8192C, 8188E, 8188F,
8192E, 8723A, 8723B): identificar el chip, eFuse, encendido y apagado, firmware
del 8051, tablas de MAC, banda base, ganancia y radio, calibraciones LC e IQ,
potencia por canal desde el eFuse, mandatos H2C, claves WEP/TKIP/CCMP en el
chip, descriptores, y el controlador de la familia `wifi`: estación o punto de
acceso, monitor e inyección, 20 y 40 MHz, A-MPDU de envío, reparto con
Bluetooth del 8723B de una antena y reinicio si el firmware deja de recibir
órdenes o si el punto se oye y no contesta nada (tres veces seguidas como mucho). Cada módulo pone su transporte (`Bus`): [ctl-wifi-realtek-n-usb](ctl-wifi-realtek-n-usb.md),
[ctl-wifi-realtek-n-pcie](ctl-wifi-realtek-n-pcie.md) y
[ctl-wifi-realtek-n-sdio](ctl-wifi-realtek-n-sdio.md).

Las tasas las elige el firmware, menos en el 8188E, donde las elige el servicio.

La parte de la calibración IQ que no depende del chip es la de
[realtek-wifi](realtek-wifi.md).

## Se toca libremente
Textos y plazos.

## No tocar sin revisar
No tiene zonas protegidas. `regs.rs` y `tablas/` son generados: se cambian
desde `herramientas/`.

## Dónde tener más cuidado
- El orden del encendido, de las tablas y de las calibraciones es el del chip.
- El chip puede llegar encendido por otro sistema: se apaga y se empieza de cero (E-438).
- Lo que `apagar` cambia, `encender` lo devuelve: en el 8188E, las patas del amplificador y del conmutador de
  antena. Entre los dos se reinicia el aparato en su bus (`Bus::renacer`), menos en los 8723 (E-449).
- El reparto de páginas y el destino de las colas tienen que decir lo mismo para cada
  número de salidas (E-440).
- `m8`, `m16` y `m32` quitan y luego ponen: las dos máscaras no se cruzan (E-441).
- El tamaño de página (`chip::pagina`) es un código, no una medida, y tiene que ser el mismo con que se
  cuentan el reparto, el borde y la tabla de páginas (E-444).
- Largos y posiciones de lo recibido y del eFuse son datos sin confiar.
- Lo que cambia entre chips va en la tabla de `chip.rs`, no en casos sueltos.

## Pruebas
Ninguna automática. En la máquina real el 8188EUS por USB funciona bien (dicho por César el
2026-12-29, con lo de E-444). Antes veía las redes sin conectarse, también con lo de E-438 a
E-441 instalado. En tres pruebas posteriores de ese día no completó la conexión, por el intervalo de guarda corto en tramas que no son HT; corregido, y ese mismo día pasó en la máquina real (E-449, dicho por César). Los demás chips están sin probar. Los datos se cotejaron como dice [I-095](../investigacion/externa/I-095.md).

### Lo que falta
- 8710BU/8188GU, 8192FU, 8192SE y 8192DE: se rechazan al identificar. 8189ES/FS
  lo rechaza el módulo SDIO. El 8188E de corte I y los chips de prueba también.
- El ahorro de energía del chip (`ahorro`): contesta `NoSoportado` y el servicio
  duerme por su cuenta. Sin TWT ni U-APSD.
- `buscar`, `proteger`, `cambiar_canal`, `fijar_potencia`, `fijar_region`,
  `fijar_antenas`, `fijar_umbrales`, `ocupacion`, `interruptor` y
  `despertar_con`: contestan lo que da la familia sin ellos (`NoSoportado`).
- Potencia máxima fija de 20 dBm y canales 1 a 14 sin límites por región.
- Seguimiento de temperatura (ajuste de potencia e IQ mientras anda) y ajuste
  del cristal por desvío de frecuencia.
- Placas con amplificadores externos: solo lo que las tablas resuelven por tipo
  de placa; ninguna probada.
- Reparto con Bluetooth del 8723A y de placas de dos antenas.
- Una sola interfaz, además de la de monitor.
- Cifrado GCMP y CCMP-256, y gestión de grupo, los hace el servicio o no los hay.
- Una conexión que no se completa deja en el diario lo mandado, lo recibido, lo oído y el estado del envío y de la
  radio. Solo en el 8188E dice además si el punto acusó las tramas de gestión (E-449).
- No hay resultado de envío por trama: `Enviada` solo llega con el recuento
  periódico del 8188E (sin marca). En los demás chips el servicio no sabe si el
  punto acusó, y `Medidas` no cuenta reintentos ni fallidas.
