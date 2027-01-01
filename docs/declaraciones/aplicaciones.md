---
id: aplicaciones
tipo: declaracion
capa: pieza
codigo: usuario/aplicaciones
depende_de: [comun, biblioteca, entorno, dibujo, aspecto, letras, configuracion, compresion, archivos, linux, distribuciones, wifi, disco, modem, impresion, bluetooth, bluetooth-pila]
decisiones: [D-015, D-019, D-028, D-029, D-035, D-044, D-057, D-063]
errores: [E-235, E-280, E-445, E-451, E-482]
zonas_protegidas:
  - ruta: usuario/aplicaciones/src/ventana_archivos.rs#pegar
    huella: ""
    motivo: "Mover entre volúmenes copia y borra: el origen solo se borra si la copia quedó entera, y nunca se pisa un nombre que ya existe."
---

# aplicaciones

## Qué hace y qué promete

`aplicaciones.elf`, los programas con ventana del escritorio. El primer
argumento de la sesión dice cuál: `terminal`, `archivos` (con carpeta
opcional), `editor` (con ruta opcional), `monitor`, `pantallas`, `wifi`, `modem`, `impresoras`,
`bluetooth`, `huellas` o `camara`. Hablan con el escritorio
por `entorno::ventanas`, se dibujan con `dibujo` con los colores, la escala y
el radio del tema, y corren en la sesión de la persona: un permiso negado se
muestra entero y el programa sigue.

**Configurables** ([D-063](../decisiones/D-063.md); probado en la máquina real (dicho por César el 2026-12-29)):

- Todos salen de `[programa]`, y `[programa.NOMBRE]` cambia solo ese. Cada control (botón, campo, lista, fila, encabezado,
  pestaña, casilla, menú, diálogo, barras, separador, medidor, gráfica) tiene su sección con aspecto y estados, y
  `[boton.wifi]` vale solo en ese programa. Los atajos van en `[atajos_de.PROGRAMA]`. Un cambio se ve sin cerrar la ventana.
- **Editor:** resaltado de Nuvarok, Rust, C, Python, shell, JSON, TOML y Markdown, y los que se agreguen en `[lenguaje.X]`, con
  colores en `[sintaxis.X]`; números, guías, espacios, sangría, ajuste de renglón, cursor, pares y guardar solo.
- **Archivos:** lista, rejilla o árbol, columnas, iconos, lugares, vista previa y con qué se abre cada tipo.
- **Terminal** (`ventana_terminal.rs`, `terminal/`): `[terminal]` y perfiles `[terminal.NOMBRE]`. Letras, cursor, historial,
  ratón, campana, pestañas y divisiones con acomodos, colores, fondo, acciones, modos, sesiones y control por órdenes.
  De fábrica solo tiene los cuatro atajos de siempre; pestañas y divisiones aparecen al darles uno.
  Solo rehace lo que cambia: el tramo distinto de cada renglón, la estela y el cursor; al correr el texto sobre un fondo liso se
  copian los píxeles ([E-451](../errores/E-451.md); probado en la máquina real (dicho por César el 2026-12-29)). Con un cuadro modal
  abierto se repinta toda la ventana en cada latido del cursor.

- **huellas** (2026-12-27, escrito, sin compilar ni probar): las de la propia cuenta:
  registrar (avisa cada toque), listar, borrar, y si con ellas se entra o se levanta el super
  sudo. Las de otra cuenta, por el intérprete con `super-sudo`.
- Los diálogos de super sudo del editor y de distribuciones aceptan además el dedo, si la
  persona lo permitió (`dedo.rs`).
- **terminal:** lanza `interprete.elf` con un canal de terminal y la muestra
  con `dibujo::rejilla`. Rueda y Mayús+RePág para lo pasado, selección con el
  ratón, Ctrl+Mayús+C y V. Lo elegido va por número de renglón y se suelta solo si su texto cambia
  ([E-445](../errores/E-445.md)). Un programa puede poner texto en el portapapeles con `OSC 52` (`portapapeles_escribir`, de fábrica en sí), y copiar
  sin nada elegido lo avisa ([E-482](../errores/E-482.md); Ctrl+Mayús+C funciona en la máquina real, dicho por César el 2026-12-31). Si el programa pide el ratón, es
  suyo, salvo con Mayús. El título que
  ponga es el de la ventana. Junta el texto y dibuja a lo más una vez cada 16 ms;
  pasar el ratón por encima no la redibuja ([E-280](../errores/E-280.md)).
  Se cierra al terminar el intérprete.
- **archivos:** lista con tamaño y fecha (zona `hora.zona`), volver, subir,
  ruta editable, abrir (lo que no es carpeta va al editor), carpeta nueva,
  renombrar, copiar, cortar, pegar, borrar con confirmación y ocultos. Escape
  para una copia o un borrado largos. El portapapeles es la ruta como texto. «Discos»
  lista las unidades ópticas: ver el disco puesto, expulsarlo o mover la bandeja
  (2026-12-27, escrito, sin compilar ni probar).
- **editor:** texto UTF-8 hasta 64 MiB, números de renglón, selección, deshacer
  y rehacer, buscar, guardar y aviso al cerrar. Lo que no es UTF-8 no se abre.
  Tras guardar un archivo de la configuración pide aplicar, muestra los problemas
  y, si una clave protegida quedó pendiente, pide el super sudo. Si guardar algo
  de `/sistema` da «sin permiso», ofrece hacerlo con el super sudo.
- **monitor:** memoria, procesador del último minuto, procesos de la sesión
  (terminar uno, con confirmación) y estado del equipo.
- **pantallas:** los monitores con su modo y su gráfica, y lo que se puede cambiar de cada uno
  (principal, encendido, resolución, lado, escala, giro, bits, HDR, frecuencia variable), el
  brillo y la gráfica principal. Nada cambia hasta «Aplicar», que lo escribe en la
  configuración. No se actualiza sola al conectar un monitor (está «Actualizar») ni los coloca
  con el ratón, y no deshace sola un modo que no se vea (2026-12-26, escrito, sin compilar ni probar).

- **raid** (`ventana_raid.rs`, 2026-12-27, escrito, sin compilar ni probar): los volúmenes de RAID
  del firmware y cómo va cada uno; armar, armar para leer, soltar, dar un disco, sacar un miembro
  y comprobar. Si una protección lo niega pide la clave del super sudo (sin dedo todavía) y la
  baja al terminar. Se abre desde el lanzador.
- **distribuciones:** el catálogo con su estado; instalar (queda estrenada) y quitar (con
  confirmación), barra de avance y, si una protección lo niega, el super sudo.
  Se abre desde el lanzador y desde el editor con la configuración abierta.
- **linux** y **terminal** con `<distribucion> <orden…>`: una aplicación de
  Linux. La primera no tiene ventana propia: presta la terminal que le dio el
  escritorio y sale con su código. La segunda la muestra en la ventana de
  terminal, que se queda abierta si no salió con 0.

Todo se maneja con ratón y con teclado.

**Cámara y TV** (`ventana_camara.rs`, `tv.rs`, `tv_sonido.rs`): elegir cámara y formato, ver, tomar foto (JPEG
si la cámara la da así; si no, BMP, en la carpeta de quien está y sin pisar nombres), buscar y
ver canales de televisión, y decidir qué programa usa qué. Si para la propia aplicación o para
otro programa falta decidir, pregunta a quien está delante y con la clave del super sudo lo deja
guardado ([camara](camara.md), permisos). La televisión se ve cuando es MPEG-2 o H.264 y alguna
gráfica lo decodifica; si no, dice por qué. Suena cuando su audio es MPEG capa II o AC-3
([camara](camara.md)): los dos canales, al compás de la imagen; la radio, sola. El sonido
se pide al `sistema` (`CANAL` `sonido`, solo para tocar) y sale por la salida preferida
(2026-12-28, escrito, sin compilar ni probar). Si el audio es otro, se ve sin sonido y lo
dice; si la imagen no se decodifica, el programa no se abre ni para oírlo. El firmware que le falte a un sintonizador sale nombrado.

**Impresoras y escáneres** (`ventana_impresion.rs`): las impresoras, los escáneres y la cola de
[impresion](impresion.md); buscar, agregar, quitar, elegir la predeterminada, ajustar, ver el
estado, imprimir un archivo y escanear. Las páginas escaneadas se guardan en la carpeta de quien
está, sin pisar ningún nombre; lo que no se pudo guardar queda en el servicio.

**Diálogo de impresión** (`imprimir.rs`), en el editor (Ctrl+P, con lo que se ve aunque no esté
guardado), en archivos («Imprimir») y en la ventana anterior: impresora, copias, color, caras y
papel, con lo que propongan las claves `impresion.*`. Solo ofrece imprimir PDF, PostScript,
JPEG, PNG, raster de impresora y texto, hasta 128 MiB (2026-12-27, escrito, sin compilar ni probar).

**Wi-Fi** (`ventana_wifi.rs`): redes a la vista con señal, banda y seguridad; guardadas y
sus ajustes; formularios para redes con contraseña, ocultas y 802.1X; punto de acceso y
quién está unido; encender, país, energía (ahorro y despertar por la red) y detalles. Los fallos se dicen en claro y enteros
en «Detalles»; sin tarjeta, lo dice. Ver [wifi](wifi.md).

**Datos móviles** (`ventana_modem.rs`): estado, operador y señal; PIN y PUK, conectar con su
APN, desconectar, operador, buscar redes, radio, itinerancia, leer, borrar y enviar SMS. Ver
[modem](modem.md). Mientras el módem busca redes o conecta, la ventana espera.
«Bluetooth» (`ventana_bluetooth.rs`): encender, visible, buscar, emparejar (ella
contesta los códigos), conectar, olvidar, batería, enviar y recibir archivos.

## Se toca libremente

Los controles (`controles.rs`), la disposición de cada ventana y sus atajos.

## No tocar sin revisar

- `pegar` de archivos: es lo único que borra un origen por su cuenta.

## Dónde tener más cuidado

- La memoria de la ventana es una sola: solo se escribe fuera de `PRESENTAR`,
  que contesta cuando el escritorio terminó de leerla.
- Solo se redibuja lo que cambió entre una lista de piezas y la siguiente
  (`base.rs`): todo lo que se ve tiene que salir de esa lista.
- Las claves protegidas están repetidas en `protegidas.rs` con su valor de
  fábrica: cambian junto con el esquema de `configuracion`.

### Lo que falta

- Terminal: derecha a izquierda, grosor de las líneas de caja, varios fondos a la vez, marcas por expresión regular, imágenes
  por archivo o memoria compartida, sacar una división a otra ventana, guiones y vigilantes. La consola propia del escritorio
  toma solo colores, historial, cursor, rueda, opacidad y teclado de `[terminal]`.
- Archivos: la vista previa lee dentro del ciclo de la ventana, y un disco lento la detiene; el panel de lugares solo va con
  el ratón.
- Editor: los pares no distinguen cadenas ni comentarios; un archivo grande se recorre entero la primera vez que se resalta.

## Pruebas

En `inicio`, sección «aplicaciones», sin ventanas: texto del editor (cambios,
deshacer, rehacer, guardado, búsqueda, columnas), orden de la lista, rutas y
claves protegidas. Las ventanas se prueban a mano en el escritorio.
