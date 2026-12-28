---
id: ctl-video-nvidia-gsp
tipo: declaracion
capa: pieza
codigo: usuario/controladores/video/nvidia-gsp
depende_de: [biblioteca, controlador, pantalla, video, video-edid]
decisiones: [D-011, D-017, D-021, D-029, D-031, D-035]
errores: []
zonas_protegidas:
  - ruta: usuario/controladores/video/nvidia-gsp/src/arranque.rs#Arranque
    huella: ""
    motivo: "El orden (región protegida, limpiador, booter o FSP, colas) y las estructuras son los de la versión 570.144: un campo corrido deja al GSP parado sin decir por qué."
  - ruta: usuario/controladores/video/nvidia-gsp/src/memoria.rs#Video
    huella: ""
    motivo: "Aparta lo del GSP y la imagen del firmware; el BAR 1 queda en identidad porque quien ya tenía mapeada esa imagen la sigue usando."
  - ruta: usuario/controladores/video/nvidia-gsp/src/clientes.rs#revisar
    huella: ""
    motivo: "Es lo que impide que un programa toque lo de todos: olvidar traducciones, vaciar cachés o usar direcciones físicas."
---

# ctl-video-nvidia-gsp

Módulo de las gráficas NVIDIA Turing, Ampere, Ada y Blackwell. El hardware lo maneja el RM, el
programa de NVIDIA que corre en el GSP; el módulo lo arranca y le pide todo por mensajes.
Investigación: [I-092](../investigacion/externa/I-092.md) y, la señal de pantalla,
[I-138](../investigacion/externa/I-138.md).

## Qué hace y qué promete

### Firmware
Solo la versión **570.144** (`nvidia/*/gsp/*-570.144.bin`), en todos los chips. Las estructuras
cambian con cada versión: otra se rechaza diciendo cuál se encontró. Un chip de otra generación
que caiga en un rango de las reglas se rechaza por su registro de identidad.

### Arranque (`arranque`, `falcon`, `fsp`, `vbios`, `fw`)
- Hasta Ada: FWSEC, sacado del BIOS de la flash, reserva la región protegida (FRTS, WPR2); el
  limpiador de memoria corre si hace falta; el booter, en el SEC2, carga el GSP.
- Blackwell: se le pide al FSP con un mensaje, y él comprueba y arranca.
- Un GSP que quedó de antes se quita primero (hasta Ada).
- Al soltar la gráfica se despide al RM y se deshace la región.

### Mensajes y objetos (`rpc`, `rm`, `datos`)
Dos colas en memoria compartida, con suma y número de cada mensaje. Todo pedido tiene plazo. Un
rechazo del RM sale con su nombre; si el GSP deja de contestar, no se le vuelve a hablar hasta
reiniciarlo. Cada espacio de direcciones es un cliente del RM aparte.

### Memoria (`memoria`, `mmu`)
BAR 1 en identidad. `reservar` da memoria visible y en cero; `reservar_oculta`, sin limpiar: **no
se le mapea a un programa**. Las tablas de páginas las escribe el módulo.

### Pantalla (`imagen/`)
Modos por el canal de núcleo y un canal por plano: HDMI, DisplayPort con entrenamiento, MST, eDP
con brillo, HDR, 10 bits, gama de 1024 pasos y matriz, puntero, un plano superpuesto y sonido,
también detrás de un concentrador. Antes de poner un modo se pregunta al RM si alcanza el ancho de
banda. Si `poner` falla, vuelve a lo anterior.
- **Lo que cabe entero se pone entero**: TMDS hasta 600 MHz con SCDC, o DisplayPort sin comprimir.
  Lo siguiente solo se usa cuando eso no alcanza.
- **HDMI 2.1 (FRL)**, desde Ampere (`imagen/frl`): el RM dice a qué velocidad cabe y la entrena.
  Si sin comprimir no entra, se comprime (DSC). Si el entrenamiento falla, el modo falla.
- **DSC por DisplayPort** (`imagen/compresion`): señal sola, RGB de 8 o 10 bits, a 12, 10 u 8 bits
  por píxel, con corrección de errores (FEC), que un eDP no necesita.
- **Frecuencia variable** por DisplayPort (también detrás de un concentrador que la deje pasar) y
  por HDMI 2.1.
- **Planos**: escalado hasta reducir a la mitad, YCbCr en BT.601, 709 y 2020, coma flotante de 16
  bits y giro de 180° desde Ampere.

### Motores (`cola`, `graficos`, `copia`, `dibujo`, `clientes`)
- Las operaciones 2D van en un canal propio, con el motor 2D y el de copia, o solo con copias.
- Cada programa tiene espacio y canales suyos. Sus órdenes se revisan (`revisar`).
- `dibujar` usa la clase 3D con cuatro sombreadores propios. Con profundidad, el color pasa por
  una copia en bloques, porque el motor no admite profundidad con color en filas.

### Video (`codec/`)
Lee H.264 de 8 bits 4:2:0 hasta 4096×4096, de Turing a Ada, y lo deja en `Nv12`.
- `h264` lee las cabeceras del flujo y lleva las referencias: ventana, marcas, largas, huecos y las
  tres clases de orden.
- Cada códec tiene un espacio que ningún programa ve y guarda ahí sus referencias, así que las que
  nombra `Decodificar` no se usan. El destino se mapea solo mientras hace falta.
- El trabajo termina con la copia al destino. Los dos canales se esperan entre sí.
- Los bloques malos se avisan por `vigilar`; el motor tapa lo que falta y el trabajo no falla.
- Un códec caído contesta por qué hasta que se cierre.

### Energía
Uso de cada motor y tres perfiles. Temperatura solo en Turing.

### Fallos, sueño y desconexión
- Un canal que no avanza en 5 s, o que el RM paró, se le quita a su dueño y su trabajo falla con la
  causa. Los demás siguen.
- **Dormir** es descargar el GSP; despertar es arrancarlo de cero y rehacer todo. `reiniciar` hace
  lo mismo con un reinicio del aparato en medio. Los clientes y códecs se pierden y se dice.
- Si la gráfica ya no está, no se le toca más.

## Se toca libremente
Textos, plazos, identificadores y comprobaciones.

## No tocar sin revisar
Las tres zonas protegidas de arriba.

## Dónde tener más cuidado
- Cambiar de versión de firmware es revisar todas las estructuras, no solo el nombre.
- Las direcciones de destino, vértices e índices de la clase 3D son de 40 bits.
- Los contadores de registros de un sombreador incluyen dos que reserva el hardware.
- Un búfer que pueda ser profundidad tiene que caer en 64 KiB.
- La memoria de un canal se suelta después del canal: el orden de los campos importa.

### Lo que falta
Nada se ha compilado ni probado en una gráfica.

**Contesta `NoSoportado`:**
- Fijar el ventilador (salvo pedir el automático, que es como está), el límite de consumo,
  su lectura, el rango y los topes de los relojes. En `open-gpu-kernel-modules` 570.144 las
  cabeceras de ventilador, temperatura y relojes (`ctrl2080fan.h`, `ctrl2080thermal.h`,
  `ctrl2080clk.h`) no traen ninguna orden y `ctrl2080pmgr.h` solo da la identificación del
  módulo; `PERF_RATED_TDP_SET_CONTROL` no fija vatios ni topes. Sin orden ni estructura
  publicadas no se escribe nada ([I-133](../investigacion/externa/I-133.md)).
- DSC detrás de un concentrador MST; por DisplayPort en YCbCr o 6 bits; comprimir 4:2:0; y con
  dos cabezas o más de cuatro cortes en DisplayPort.
- HDMI FRL en Turing, que no lo tiene; y un monitor sin «cualquier tasa» cuya primera tasa que
  entra tiene fracción (los parámetros comunes solo dan 8, 10 y 12 bits por píxel).
- G-SYNC.
- Sonido por DVI. I²C con un monitor que no esté directo en un DisplayPort.
- Planos girados 90° o 270° (la fuente no lo trae), C8, o más de uno superpuesto: la fuente fija
  las ventanas 2N y 2N+1 a la cabeza N y deja el reparto libre como pendiente.
- Escalar a menos de la mitad, o una ventana sin escalador.
- Mostrar memoria del sistema o de otra gráfica: `importar` solo sirve para copiar.
- `dibujar` con sombreadores del cliente, que el servicio describe para GCN y RDNA (`ordenar` sí
  los admite); con destino, vértices o índices más allá de 1 TiB; con profundidad fuera de la
  memoria de video.
- `esperar_valla` de un motor suelto.
- Escribir video (NVENC), y leer otra norma que H.264: sin fuente pública. En Blackwell, tampoco H.264.
- H.264 partido en campos, con grupos de trozos, de más de 8 bits o que no sea 4:2:0, y trozos SP y SI.

**No se hace y no se nota en la respuesta:**
- Temperatura fuera de Turing, relojes, consumo y ventiladores: no salen en `medidas`, por lo
  mismo: no hay orden publicada que los dé.
- La colorimetría por DisplayPort no va en un paquete VSC.
- Un concentrador que el firmware encendió con un solo monitor sigue así hasta apagarse.
- La tabla de brillo del ACPI no se usa.
- Escalar una parte de una superficie con filtro (dos puntos) puede leer un punto fuera de ella. Se
  escala sobre los valores de la superficie, sin las matrices de ICtCp que la fuente mete.
- BT.601 y BT.2020 solo cambian la matriz de YCbCr a RGB: no se convierten los primarios.
- El tope de frecuencia que declara el monitor para variar no se impone, igual que en la fuente.
- Un enlace HDMI FRL perdido (el monitor se apagó sin desenchufarse) no se entrena solo, y lo que
  el firmware dejó en FRL no se reconoce como tal.
- Un enlace DisplayPort comprimido no revisa si el sonido cabe en el blanqueo.
- No hay forma de comprobar que la imagen se ve.
- El reloj de la memoria no se ajusta durante la frecuencia variable.
- El limpiador de la región de video protegido no corre en Turing ni Ampere.
- En Blackwell no se quita una región protegida que haya quedado de antes.

## Pruebas
Por `probar`:
- **Bios**: la versión leída. **Pantalla**: modos y volver a la imagen del firmware.
- **Motores**: la lista que da el RM.
- **Aceleracion**: llenar, copiar y convertir, mirando los puntos; y leer un cuadro H.264 que va sin
  comprimir, comparando todos sus puntos. Esa no cubre la predicción entre cuadros.
- **Dibujo**: color con recorte, textura y profundidad, mirando dos puntos de cada uno.
