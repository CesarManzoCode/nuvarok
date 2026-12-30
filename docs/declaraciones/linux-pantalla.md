---
id: linux-pantalla
tipo: declaracion
capa: personalidad
codigo: usuario/linux/src/{pantalla,sonido,camara.rs,camara}
depende_de: [linux, escritorio, entorno, sonido, camara, teclado]
decisiones: [D-015, D-021, D-031, D-035]
errores: [E-252, E-318, E-442, E-443]
zonas_protegidas:
  - ruta: usuario/linux/src/pantalla/superficie.rs#aplicar
    huella: ""
    motivo: "Lee la memoria que da un programa con medidas que él dice: se acotan antes de reservar y la lectura falla en vez de salirse."
  - ruta: usuario/linux/src/pantalla/cable.rs#Args
    huella: ""
    motivo: "Todo lo que manda un cliente entra por aquí."
  - ruta: usuario/linux/src/pantalla/x11/cable.rs#Vista
    huella: ""
    motivo: "Todo lo que manda el servidor de X, que es un programa de la distribución, entra por aquí."
---

# linux-pantalla

## Qué hace y qué promete
Los programas de Linux con ventana, con sonido y con cámara.

**Ventanas.** La personalidad es el compositor de Wayland: un servidor por
`Mundo`, en `$XDG_RUNTIME_DIR/wayland-0`, con su propio hilo y su propia
conexión con el escritorio. `pantalla::preparar` lo arranca y devuelve las
variables de entorno, que además hacen dibujar por programa (no hay
aceleración). Cada ventana de nivel superior es una ventana del escritorio y
cada menú una ventana hija; el marco lo pone el escritorio.

- Portapapeles unido al de Nuvarok (solo texto entre los dos; cualquier tipo
  entre programas de Linux); selección primaria; arrastrar dentro del programa.
- Teclado con el mapa XKB que da [teclado](teclado.md) para la distribución
  puesta (`teclado.activa` o `teclado.distribucion`) y el `teclado.fisico`; lo
  compila el `xkeyboard-config` de la distribución de Linux. La repetición la
  hace el programa.
- Lo que escriben los métodos de entrada y las cadenas llega como texto: a quien
  activó `text-input`, con `commit_string`, y lo compuesto a medias con
  `preedit_string`; a los de X11 que usan XIM, por el método de entrada propio
  (`x11/xim.rs`); a los demás, poniendo cada carácter en una de ocho teclas
  libres del mapa (`I248`–`I255`) y pulsándola.
- XIM: el gestor de ventanas se anuncia como `@im=nuvarok` (`XMODIFIERS`),
  transporte de X 0.0. No pide teclas al programa: solo le entrega lo escrito
  (`XIM_COMMIT`, en «compound text») y lo compuesto, a quien pidió avisos de
  preedición. No hay estilos con ventana propia ni sobre el cursor, ni se le
  dice al escritorio dónde está el cursor: las candidatas van abajo. Sin probar
  con ningún programa.
- Las teclas de reproducción llegan a la ventana con el foco como teclas
  multimedia. No hay MPRIS: un reproductor sin foco no las recibe.
- El escritorio no escala (escala 1). La inhibición de inactividad no hace nada
  porque el bloqueo por inactividad no la mira. Sin táctil ni `dmabuf`.
- Los búferes compartidos se copian al `commit` leyendo la memoria (no se
  mapean) y se sueltan al momento. ARGB8888 y XRGB8888 se leen directamente a lo que guarda la superficie (de una
  sola vez si los renglones van seguidos).
- Los refrescos salen de una cuenta fija y cada cuadro se da en el primero después de su `commit`, con la hora de ese refresco
  ([E-318](../errores/E-318.md); 2026-12-24, escrito, sin probar en la máquina real).
- Lo que falta: aceleración para los programas de Linux. No hay `/dev/dri`, así que `drmGetDevices2` no encuentra nada, Mesa
  dibuja por programa y Chromium niega WebGL.
  - Lo que Brave escribe en la terminal por eso sale igual en un Linux sin GPU (comprobado el 2026-12-28 con la versión
    1.99.55 y Mesa 26.3.1): `drmGetDevices2() has not found any devices` y `WebGL1 blocklisted`, una vez por cada página
    que lo pide. El navegador no da WebGL sobre `llvmpipe`, con o sin las variables de `ENTORNO`.
  - `MESA-EGL: warning: Not allowed to force software rendering…` sale por `LIBGL_ALWAYS_SOFTWARE=1`. Se dibuja igual. Sin
    la variable, un programa de X11 escribe dos avisos de DRI3, así que se queda.
  - No son de la pantalla: `Hash Manager Error : 1` lo escribe Chromium con un diccionario sano (`parse_aliasf` devuelve
    `true` al terminar bien y `LoadAFLines` lo toma por un error; visto en su código), y el de `org.freedesktop.UPower` es
    que la distribución no trae el paquete `upower`.
- Visual Studio Code, instalado con `yay` en Arch, funcionó en la máquina real (dicho por César el 2026-12-28).
- Brave se cerraba solo al cargar un icono, porque `bwrap` no podía arrancar: [E-442](../errores/E-442.md) y, con eso ya
  instalado, [E-443](../errores/E-443.md). Con los dos ya no se cierra (dicho por César el 2026-12-29).
- Componer (2026-12-23; escrito, sin probar en la máquina real): solo la zona que cambió. Sin giro ni escalado real
  (también con escala o `wp_viewport` si cada punto del búfer es uno de la superficie) se copia por filas, el daño
  que sube es el copiado, la superficie de más atrás que tapa la zona se copia sin mezclar y los tramos opacos de 16
  puntos no se mezclan.

**Sonido.** Una tarjeta ALSA en `/dev/snd` (`controlC0`, `pcmC0D0p`,
`pcmC0D0c`, `timer`), solo si hay servicio `sonido`. Varios flujos a la vez
(los mezcla el servicio), con `mmap` o con lectura y escritura. Se suena en la
salida predeterminada y se graba de la primera entrada conectada.

## X11
Lo sirve el Xwayland de la distribución (`/usr/bin/Xwayland`) como cliente de este servidor; sin él no hay `DISPLAY`.
- La personalidad escucha en `/tmp/.X11-unix/X<n>` y en el abstracto del mismo nombre (el primer número libre), con su
  `/tmp/.X<n>-lock`, y `preparar` agrega `DISPLAY=:<n>`. Con la primera conexión arranca
  `Xwayland -rootless -shm -listenfd … -wm <fd> -displayfd <fd>` con las credenciales de la persona y
  `WAYLAND_SOCKET`, sin `-auth` (entran las conexiones locales). Si termina, lo arranca la conexión siguiente; si
  termina sin haber estado listo, se cierran las que esperaban.
- `xwayland_shell_v1` solo se anuncia a ese cliente.
- El gestor de ventanas (`x11/gestor.rs`) casa cada ventana con su superficie por `WL_SURFACE_SERIAL` (o
  `WL_SURFACE_ID` en un Xwayland viejo). Las gestionadas son ventanas del escritorio, que decide tamaño y lugar: a
  un cambio pedido por el programa se le contesta lo que tiene. Las posiciones en X siguen a las del escritorio (al
  cambiar tamaño o foco y antes de cada clic). Las `override-redirect` son hijas de su ventana madre.
- Maximizar solo se anota (el mosaico reparte el sitio); pantalla completa y minimizar van al escritorio; el foco va en
  los dos sentidos.
- Portapapeles y selección primaria en los dos sentidos (`x11/seleccion.rs`, con `INCR`), cualquier tipo entre X y
  Wayland y solo texto con Nuvarok. El arrastrar (XDND) es entre ventanas de X y el gestor no lo toca.

## Cámaras
`/dev/video*` por V4L2, uno por cada cámara que haya al arrancar o aparezca. Cada apertura es
una conexión propia con [camara](camara.md) a nombre de `linux:<programa>`: valen sus
permisos. Capacidades, formatos, tamaños y ritmos, controles, y captura por `mmap` con `poll`.

No hay: `read()`, memoria del programa (`USERPTR`) ni `DMABUF`, sucesos de V4L2, recorte y
selección, la clase en `sysfs` para `udev` (quien busca las cámaras ahí no las encuentra, quien
abre `/dev/video0` sí), ni se quitan los nodos de una cámara desenchufada.

- Le dice al escritorio el programa (`app_id` o la clase de X) y la distribución de cada ventana, para sus reglas
  ([D-063](../decisiones/D-063.md); probado en la máquina real (dicho por César el 2026-12-29)).

## Se toca libremente
Las variables de entorno, las versiones y formatos que se anuncian, los nombres
de la tarjeta y sus controles, los límites de `parametros`.

## No tocar sin revisar
- `Superficie::aplicar`: medidas acotadas antes de reservar y de leer.
- El lienzo de una ventana no conserva lo anterior: `componer` lo pasa a alfa suelto en su sitio para escribirlo;
  solo vale dentro de la zona que se está componiendo.
- `cable::Args`: ningún dato del cliente se usa sin comprobar.
- `x11::cable::Vista` y `largo_de_mensaje`: lo que se sale de un mensaje da cero y los largos tienen tope.

## Dónde tener más cuidado
- Un cliente que no lee o manda sin parar no puede parar a los demás: las
  escrituras no esperan y tienen tope, y las lecturas van por turnos.
- Las listas de objetos, superficies, ventanas y lo guardado por cliente tienen
  tope; todo lo de un cliente se quita cuando se va.
- El servidor no comparte su estado: lo que venga de otros hilos entra por
  colas y canales y toca su timbre.
- El gestor de X nunca espera una respuesta: Xwayland puede estar esperando a este mismo hilo. Cada petición con
  respuesta deja anotado qué hacer con ella, en orden.
- En PCM las posiciones van módulo `boundary` y la página de control es la que
  manda sobre la posición del programa.
- Los servidores de sonido buscan las tarjetas por `udev`, `/sys/class/sound` y
  `/proc/asound`; eso lo dan los archivos virtuales (`linux-virtuales`), que
  preguntan con `sonido::hay` e `informe`. Nombre, sentidos y números de la
  tarjeta tienen que coincidir en los dos.

## Pruebas
No hay pruebas automáticas: se prueba con programas de la distribución
(`weston-info`, `foot`, un programa GTK, `xterm`, `xeyes`, `xclip`, `aplay`, `arecord`, `speaker-test`).
