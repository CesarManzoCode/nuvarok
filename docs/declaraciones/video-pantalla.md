---
id: video-pantalla
tipo: declaracion
capa: pieza
codigo: usuario/controladores/video/amdgpu/src/dcn
depende_de: [video-atom, video-edid, video-gpu]
decisiones: [D-011, D-017, D-029, D-035]
errores: [E-192, E-193, E-197, E-198, E-204]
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
sabe volver. Entero en DCN 2.1; en las demás generaciones, sobre la señal del firmware. Lo aprendido del aparato está en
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
- **Segundo plano** (`plano`), **cursor** (`cursor`, `mover_cursor`) y **curva de
  color** (`gama`): se aplican juntos en un cuadro; si no se puede, queda lo
  anterior. Lo que se sale de la pantalla se recorta.
- **Cuadros:** `esperar_vsync` con plazo, o `avisar_vsync` y `atender_vsync` por
  interrupción. Ninguna espera de registro es sin plazo, y su error dice registro
  y valor ([D-035](../decisiones/D-035.md)).
  Desde el 2026-12-23 (escrito, sin probar en la máquina real) `esperar_vsync` duerme en vez de girar: calcula
  el comienzo del cuadro siguiente con el período del modo y el último que vio, despierta 0,6 ms antes y mira
  el contador. Sin fase vista (la primera vez, tras 120 cuadros sin esperar, con otro período o si durmió de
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
- **Las demás generaciones** (`dcn/vista.rs`, `dcn/v2_1/firmware.rs`): DCE 12.0 y 12.1 y DCN 1.0, 2.0, 3.0, 3.1, 3.2, 3.5,
  3.6 y 4.1 se ven con las direcciones de DCN 2.1, y `v2_1` las lee sin saber cuál es. La vista solo conoce lo
  cotejado: lo demás se lee 0, y **solo deja escribir** HPD, AUX, I2C y sus patas, paso, dirección, cambio y puntero.
  Con ella no se cambia de modo: `mostrar` pone otra superficie de la misma forma, también cuando el
  firmware reparte la imagen entre varias tuberías, y `devolver` repone la suya.
- **No hace:** entrelazado, YCbCr, más de 8 bits por color en el cable, HDR,
  varios monitores por un DP, USB-C. Lo pedido fuera de esto es un error con su
  causa.

## Se toca libremente

El texto de `informe`, las pruebas, los filtros de escalado (la suma de cada fase
debe dar 1 exacto) y los márgenes hacia arriba.

## No tocar sin revisar

- `encender_cabeza`, `apagar_cabeza`, `poner_modo`, `encender_senal` y
  `salida::apagar`: el orden y la vuelta atrás (ver arriba).
- `calculo.rs`: plazos y marcas. Un valor corto se ve como parpadeos o
  franjas solo con la memoria cargada.
- `registros.rs`: direcciones, campos y pasos por instancia.
- `dcn/vista.rs`: qué se puede escribir. Un registro de más escribe a ciegas en una pantalla encendida.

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

DisplayPort no se prueba: no hay monitor DP en la máquina.
