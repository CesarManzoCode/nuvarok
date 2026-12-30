---
id: video-pantalla
tipo: declaracion
capa: pieza
codigo: usuario/controladores/video/amdgpu/src/dcn
depende_de: [video-atom, video-edid, video-gpu]
decisiones: [D-011, D-017, D-029, D-035]
errores: [E-192, E-193, E-197, E-198, E-204, E-468]
zonas_protegidas:
  - ruta: usuario/controladores/video/amdgpu/src/dcn/v2_1/mod.rs#encender_cabeza
    huella: ""
    motivo: "El orden de encendido: tiempos en negro, señal, planos, destapar y comprobar. Cambiarlo puede dejar la pantalla negra sin forma de ver el error."
  - ruta: usuario/controladores/video/amdgpu/src/dcn/v2_1/mod.rs#apagar_cabeza
    huella: ""
    motivo: "El orden de apagado, y que siga aunque un paso falle: una salida a medio apagar no vuelve a encender, y entonces tampoco vuelve el modo anterior."
  - ruta: usuario/controladores/video/amdgpu/src/dcn/v2_1/mod.rs#poner_modo
    huella: ""
    motivo: "Todo se rechaza antes de tocar la pantalla y todo fallo vuelve al modo anterior. Sin eso, un modo malo deja la máquina sin imagen."
  - ruta: usuario/controladores/video/amdgpu/src/dcn/v2_1/salida.rs#encender_senal
    huella: ""
    motivo: "Atributos de HDMI antes del transmisor y codificador repetido después: al revés la señal sale como DVI, sin sonido ni paquetes. La unión con el codificador va también después del transmisor: su tabla la borra y el monitor queda sin señal."
  - ruta: usuario/controladores/video/amdgpu/src/dcn/v2_1/salida.rs#apagar
    huella: ""
    motivo: "Los tiempos se detienen antes que el transmisor, que es quien les da el reloj en HDMI."
---

# video-pantalla

El motor de pantalla, dentro de la pieza de video (`usuario/video`).
Toma lo que el firmware dejó encendido, cambia de modo, muestra superficies y
sabe volver. Sirve de DCE 12 a DCN 4.1. Lo aprendido del aparato está en
[I-051](../investigacion/externa/I-051.md) y, de las otras generaciones, en
[I-087](../investigacion/externa/I-087.md).

## Qué hace y qué promete

- **Tomar** (`MotorPantalla::tomar`): lee salidas, tuberías, codificador, relojes
  y marcas y guarda una foto; no apaga ni cambia nada. El reloj de píxel se mide
  contra el reloj fijo de la gráfica y se ajusta al de la norma.
- **Conectores:** `conectores()` dice cuáles tienen algo enchufado;
  `leer_edid()` lee por I2C o, con un monitor DP, por AUX. Un adaptador pasivo de
  DP a HDMI se trata como HDMI con el tope que declara.
- **Modo** (`fijar_modo`): solo modos progresivos que el monitor declara;
  `fijar_modo_forzado` se salta esa condición y es solo para una orden explícita
  de quien usa la máquina. Antes de tocar nada comprueba superficie, reloj del
  monitor y del transmisor, plazos y relojes. Si la señal es la misma no apaga.
  **Si algo falla vuelve solo al modo anterior**, y el error dice las dos cosas.
- **Superficie** (`cambiar_superficie`): lineal, en memoria de video, con paso y
  dirección múltiplos de 256; entra entera en un cuadro. Si mide distinto que
  el modo, se escala. `cambio_pendiente` dice si ya entró: hasta entonces la
  memoria anterior no se puede soltar.
- **Planos superpuestos** (`plano`; uno por tubería libre), **cursor** (`cursor`, `mover_cursor`) y **curva de
  color** (`gama`): se aplican juntos en un cuadro; si no se puede, queda lo
  anterior. Lo que se sale de la pantalla se recorta.
- **Cuadros:** `esperar_vsync` con plazo, o `avisar_vsync` y `atender_vsync` por
  interrupción. Ninguna espera de registro es sin plazo, y su error dice registro
  y valor ([D-035](../decisiones/D-035.md)).
  Desde el 2026-12-23 (escrito, sin probar en la máquina real) `esperar_vsync` duerme en vez de girar: calcula
  el comienzo del cuadro siguiente con el período del modo y el último que vio, despierta 0,6 ms antes y mira
  el contador, dormido entre una mirada y otra ([E-468](../errores/E-468.md)). Sin fase vista (la primera vez, tras 120 cuadros sin esperar, con otro período o si durmió de
  más) mira el contador el cuadro entero. Vuelve en el mismo momento que antes: al empezar el cuadro.
  `Registros` da para esto `dormir_us` y `ahora_ns`. Las esperas de encender, apagar y comprobar siguen
  mirando el contador.
- **Volver** (`restaurar`): repone modo, tuberías, marcas y relojes de la foto; si
  la señal no cambió, sin parpadeo. Al final comprueba que la salida no se quede sin
  datos y, si se queda, la enciende de nuevo. El mínimo de reloj de datos pedido al
  procesador de energía no se puede leer y por eso queda como estaba pedido.
- **Que se vea** (`asegurar_imagen`): si la salida falla o lo que sale es todo negro,
  la enciende de nuevo y dice qué hizo. Se llama cuando se sabe que hay algo que mostrar.
- **Comprobar** (`salida::verificar`): además de los cuadros y el transmisor, que este reciba la
  imagen de su codificador, en el modo de señal pedido ([E-197](../errores/E-197.md)). El `informe` trae esos registros.
- **Relojes:** DISPCLK y DPPCLK se leen de los contadores de la gráfica. Nunca se pide
  menos de lo que necesita lo que se está viendo ([E-192](../errores/E-192.md)).
- El transmisor se enciende con las órdenes del BIOS de video
  ([video-atom](video-atom.md)); no usa DMUB. Los relojes se piden por el buzón de
  pantalla de [video-gpu](video-gpu.md), que sirve aunque el motor gráfico no arranque.
- **Todas las generaciones** (DCE 12.0 y 12.1, DCN 1.0, 2.0, 3.0 a 3.0.3, 3.1.2 a 3.1.6, 3.2, 3.5, 3.6 y 4.1) usan este mismo
  motor. `dcn/tabla.rs` dice dónde quedó en cada una cada registro y campo de DCN 2.1, y qué registros
  tiene de más; `dcn/vista.rs` traduce; `dcn/generacion.rs` dice cuántas partes hay, sus relojes y sus demoras. Lo que
  de verdad es distinto está en su archivo: `doce.rs` (DCE 12) y `uno.rs` (DCN 1.0). La Cezanne no pasa por la vista.
  Si una de las demás no se puede tomar así, queda la señal del firmware (`firmware.rs`): solo cambia de superficie.
- **Encender de cero:** cualquier conector HDMI, DVI, DisplayPort, eDP o USB-C, esté o no encendido por el firmware, y
  tantos a la vez como salidas tenga la gráfica. DisplayPort entrena de lo más rápido a lo más lento, con 8b/10b y, donde
  lo hay, 128b/132b.
- **Camino de alta velocidad** (`hpo.rs`, `frl.rs`): se usa **solo si el modo no cabe por el normal**. HDMI 2.1 (FRL) desde la
  DCN 3.0 salvo la 3.0.1, uno por gráfica; DisplayPort de 10, 13,5 y 20 Gb/s por carril desde la 3.1.2, dos (cuatro en la
  4.1). Si el DisplayPort rápido no entrena, el modo se intenta comprimido por un enlace normal.
- **Compresión** (`comprimir.rs`, DSC con corrección de errores): solo si el modo no cabe entero y el monitor descomprime.
- **Varios monitores por un DisplayPort** (`red.rs`, MST): cada uno es un conector con número desde 1000. Se
  reparte el enlace, y un modo que no cabe con los demás se rechaza antes de tocar nada.
- **Color:** 8, 10 o 12 bits por color, colorimetría BT.2020 y P3, metadatos de HDR (PQ y HLG), matriz y curva. Solo lo que
  el EDID declara. En HDR, sin bits pedidos, se prueba 10.
- **Codificación en el cable** (escrito, sin compilar ni probar; [I-132](../investigacion/externa/I-132.md)): RGB, o YCbCr
  4:4:4, 4:2:2 y 4:2:0 de rango limitado por HDMI y DisplayPort, con la matriz de salida, el submuestreo y el paquete AVI o los
  atributos y el VSC. 4:2:0 lleva el reloj a la mitad. Sin pedir codificación va RGB; solo si el modo no cabe así se prueba
  4:2:0 (si el EDID lo admite para ese modo) y 4:2:2. Un modo que el EDID admite solo en 4:2:0 se pone en 4:2:0, y pedirlo en
  otra es un error. La colorimetría sin pedir es BT.601 hasta 576 líneas y BT.709 desde ahí. 4:4:4 en DCN 2.0 a 3.6; 4:2:2 en
  DCN 2.0 a 3.6, salvo por HDMI en 3.5 y 3.6; 4:2:0 en DCN 2.0 y 2.1.
- **Frecuencia variable:** por DisplayPort (Adaptive-Sync), por HDMI con el bloque de AMD (FreeSync) y, si no lo trae, con el de
  HDMI 2.1 (VRR, desde la DCN 3.0). Cada cuadro dura hasta que llega la imagen siguiente, con tope en el mínimo del monitor.
- **Panel fijo** (`panel.rs`): energía, espera de 500 ms entre apagado y encendido, luz al final, y brillo por AUX o por la pata PWM.
- **Aviso de conexión:** `avisar_conectores` y `atender_conectores`. Un monitor DisplayPort que llama porque perdió el enlace se
  entrena otra vez (`atender_llamada`).
- **Despertar** (`despertar`): si la pantalla perdió la energía, prepara los transmisores con el BIOS de video y enciende cada
  salida con lo que mostraba. Una que falla no impide las demás.
- **No hace:** entrelazado. Lo pedido fuera de esto es un error con su causa.

## Se toca libremente

El texto de `informe`, las pruebas, los filtros de escalado (la suma de cada fase
debe dar 1 exacto) y los márgenes hacia arriba.

## No tocar sin revisar

- `encender_cabeza`, `apagar_cabeza`, `poner_modo`, `encender_senal` y
  `salida::apagar`: el orden y la vuelta atrás (ver arriba).
- `calculo.rs`: plazos y marcas. Un valor corto se ve como parpadeos o
  franjas solo con la memoria cargada.
- `registros.rs`: direcciones, campos y pasos por instancia.
- `dcn/tabla.rs`: sale de un programa que compara los encabezados de AMD nombre por nombre. Un registro que la versión no
  tiene no está, se lee 0 y no se escribe.

## Dónde tener más cuidado

- **El sonido va por el mismo codificador** (`SalidaActiva::dig`): quien lo usa lo
  apaga antes de un cambio de modo y lo enciende después.
- El cursor lo dibuja cada tubería antes de escalar: con un plano escalado cambia
  de tamaño, y bajo un segundo plano translúcido se ve en los dos.
- Los relojes y las marcas solo suben mientras el motor está en uso; bajan al
  restaurar.
- `salida` caduca al cambiar de modo: se usa la que devuelve `fijar_modo`.
- El firmware deja en `MPCC_ABAJO` valores que no usa: solo se sigue si el mezclador
  está mezclando ([E-193](../errores/E-193.md)).
- La tabla que enciende el transmisor borra su unión con el codificador ([E-197](../errores/E-197.md)).
- La suma de la imagen se toma antes del codificador: no dice que el monitor reciba señal.
- La memoria de la curva de color solo se escribe con el ahorro prohibido ([E-198](../errores/E-198.md)).
- No se tocan registros de un transmisor apagado ([E-204](../errores/E-204.md)).
- Un registro compartido entre salidas se cambia por campo, nunca entero.
- Los registros de video de DP se numeran por codificador y los del enlace por
  transmisor; pueden no coincidir.

- En la DCN 3.1 en adelante el mismo reloj (DTBCLK) sirve a todas las salidas de alta velocidad: solo se suelta con la última.
- Con HDMI 2.1 o DisplayPort 128b/132b el codificador normal no interviene: el sonido y los paquetes van por otros registros
  (`SalidaActiva::alto`).
- Una red MST cambia sola: un conector con número desde 1000 puede dejar de existir entre una llamada y la siguiente.

### Lo que falta
- **Nada de lo que no es la Cezanne se ha compilado ni visto en un aparato**, y en ella tampoco los avisos de conexión, MST, DSC, HDR,
  frecuencia variable, varios monitores ni planos múltiples (2026-12-28).
- **DMUB:** no se usa. Sus órdenes de transmisor, codificador y reloj son las mismas del BIOS de video, con los mismos
  parámetros. En la Cezanne el PSP carga su microcódigo y nadie lo arranca; en las demás no se carga: falta darle sus ventanas de
  memoria, soltarlo y hablarle por su buzón. Sin él no hay ahorro del panel (PSR, Replay) ni apagado de la pantalla en reposo (IPS).
- **YCbCr:** ninguno en DCN 1.0, DCE 12 ni DCN 4.1, ni con la pantalla del firmware; 4:2:0 tampoco en DCN 3.0 en adelante;
  4:2:2 por HDMI tampoco en 3.5 y 3.6. No va por HDMI 2.1, por 128b/132b, comprimido ni a los monitores de una red MST. 4:2:0
  por HDMI solo con 8 bits por color. No se comprobó que la lista de modos que ve el usuario traiga los que son solo de 4:2:0.
  Una salida que el firmware deje en YCbCr se toma como RGB.
- **Tabla de color de tres dimensiones (3DLUT):** la familia `video` no tiene con qué pedirla.
- **Una tubería por salida.** Un modo que pide dos no se pone: el tope es el reloj de la gráfica, 720 MHz de píxel en la DCN 1.0, y
  por el camino de alta velocidad 730 MHz en la 3.0 y 600 MHz en la 3.1.2, 3.1.5 y 3.1.6.
- **DSC** por HDMI 2.1, por 128b/132b y detrás de un concentrador; y con fracciones de bit por punto (van 8, 10 y 12).
- **MST:** cuatro monitores por conector; sin frecuencia variable, 128b/132b ni I²C con el monitor. Sin interrupción, la red se
  lee en cada `conectores()`.
- **USB-C:** los pares libres se leen de la gráfica en DCN 2.0 a 3.0; en las demás se supone que son los cuatro, y si no, el entrenamiento
  baja solo. El cambio de modo del conector es de su controlador.
- Brillo por la pata PWM y secuencia del panel en la DCN 3.0.1.
- Una salida que el firmware deje por el camino de alta velocidad no se reconoce al tomar: queda la señal del firmware.
- En las tarjetas DTBCLK no se vuelve a bajar: su buzón no tiene orden para pararlo.
- **DCN 1.0:** la curva se aplica antes de mezclar los planos: un plano translúcido con curva puesta no sale exacto.
- **DCE 12:** sin planos superpuestos; cursor hasta 128×128; 10 bits por dentro; marcas de memoria fijas y holgadas; no pide voltaje al
  procesador de energía.
- Girar, y recortar o mover el plano principal.

## Pruebas

`pantalla::probar(regs, atom, motor, mem)`, que corre el servicio de video a
pedido, en la máquina real. Usa la suma de comprobación de la imagen que sale,
así que nota una pantalla negra sin nadie mirando. Los modos se cambian de verdad:
la imagen se apaga unos segundos.

- **cuentas:** plazos contra los valores leídos de la gráfica en marcha, recortes,
  filtros y curva.
- **estado, EDID, vsync:** informe, lectura de cada monitor enchufado, cuadros y
  aviso de blanqueo.
- **cambio de superficie, segundo plano, cursor, gama:** cada cambio altera la
  imagen y al quitarlo vuelve la misma suma.
- **cambio de modo:** un modo no declarado se rechaza sin tocar nada; hasta tres
  tamaños distintos se ponen, con su reloj medido.
- **volver a lo del firmware.**

DisplayPort no se prueba: no hay monitor DP en la máquina. Tampoco HDMI 2.1, MST, DSC, HDR, YCbCr ni la frecuencia variable.
