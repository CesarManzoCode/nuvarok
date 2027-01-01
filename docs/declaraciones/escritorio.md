---
id: escritorio
tipo: declaracion
capa: pieza
codigo: usuario/escritorio
depende_de: [comun, biblioteca, entorno, dibujo, aspecto, letras, configuracion, archivos-cliente, buses, controlador, red, sonido, camara, usuarios, teclado, video, usb, entrada, linux, wifi, modem, bluetooth, bluetooth-pila]
decisiones: [D-012, D-015, D-019, D-029, D-035, D-044, D-059, D-062, D-063, D-065, D-066]
errores: [E-235, E-236, E-272, E-288, E-307, E-450, E-451, E-453, E-455, E-456, E-459, E-464, E-465, E-467, E-473, E-475, E-476, E-477, E-482]
zonas_protegidas:
  - ruta: usuario/escritorio/src/pantalla.rs#soltar
    huella: ""
    motivo: "Devuelve la pantalla a la consola del núcleo al salir y ante cualquier error; sin eso un fallo del escritorio deja la máquina sin nada que ver."
  - ruta: usuario/escritorio/src/pantalla.rs#presentar
    huella: ""
    motivo: "Cada superficie lleva su propio daño pendiente y nunca se lee la memoria de video; escribir solo lo del cuadro en curso deja restos del anterior."
  - ruta: usuario/escritorio/src/principal/ventanas.rs#copiar
    huella: ""
    motivo: "Lee la memoria que entrega un programa: las medidas se acotan antes de reservar y de leer."
---

# escritorio

## Qué hace y qué promete
`escritorio.elf`: el escritorio gráfico (D-015, D-019). `sistema.elf` lo lanza
con la sesión y los canales `video` y `usb`; al salir vuelve la consola.

- Teclado y puntero llegan de [entrada](entrada.md) (canal `entrada`, con el
  mismo protocolo de `usb`); sin él, o si se corta, de `usb`. Un puntero
  absoluto (pantalla táctil, lápiz) lleva el cursor al punto, sin aplicar la
  velocidad del ratón.

- Toma la pantalla, usa el modo de `pantalla.modo` (automático: el puesto),
  compone en memoria normal y copia solo lo dañado a la superficie oculta, que
  muestra en vsync. Cursor de la gráfica y, si falla, dibujado por programa.
  Copia con la gráfica solo si medida resulta más rápida y se comprobó, leyendo
  puntos repartidos, que lo copiado llega ([E-272](../errores/E-272.md)); si falla,
  sigue con el procesador. Atiende cambios de monitor y la recuperación de la gráfica.
- Ventanas en mosaico (se parte el lado largo de la que tiene el foco) o
  flotantes, hasta 64, en hasta 20 espacios, con diálogos y pantalla completa.
  Todo se hace con los atajos de `atajos.*` y también solo con el ratón: barra
  con «Programas» y «Salir», botones de cada ventana, arrastrar el título y los
  bordes, clic derecho en el fondo.
- **Varias pantallas** (`extras.rs`, `plano.rs`, `tono.rs`; 2026-12-26, escrito, sin compilar ni
  probar): todo monitor conectado se enciende en su modo preferido, a la derecha del anterior,
  salvo lo que diga `pantalla.monitores` (modo, lugar, escala, giro, bits, HDR, frecuencia
  variable, apagado). Cada uno muestra un espacio y lleva su ritmo; de fábrica la barra, los avisos y el
  origen del plano son de la principal. Las ventanas pasan arrastrándolas, con `mover` y `foco`
  hacia ese lado, o con `otra_pantalla` y `llevar_a_otra_pantalla`.
- Al desconectar una, su espacio y sus ventanas quedan donde se llega con `espacio`, y vuelven
  a ella cuando regresa. Si se va la última de la gráfica principal, sigue en otra gráfica.
- Lo compuesto llega a las demás pantallas con el procesador, estén en la gráfica que estén. La
  principal sin escala, giro ni color pedidos usa el mismo camino de siempre; con un solo
  monitor no cambia nada.
- `pantalla.grafica` y `pantalla.principal` eligen gráfica y monitor principales;
  `pantalla.dedicada = apagada` baja la corriente de las que no muestran nada.
- Lanzador que filtra al escribir (los programas con ventana y los del
  sistema; estos últimos en una terminal propia del escritorio, y «Huellas») y menú de salir,
  suspender, reiniciar y apagar. Entre ellos, «Cámara y TV» de [aplicaciones](aplicaciones.md).
- Con la personalidad de Linux elegida, el lanzador lista además sus aplicaciones y «Distribuciones de Linux…». Arriba
  tiene pestañas: «General» y una por distribución con aplicaciones; se ve y se busca solo en la elegida. Se cambia con un
  clic, las flechas izquierda y derecha o el tabulador ([D-062](../decisiones/D-062.md); probado en la máquina real y aprobado por César el 2026-12-29). No llama él a `EJECUTAR`: abre `aplicaciones.elf`,
  que lo hace, para no esperar a quien se conecta con él.
- `escritorio.mostrar_terminal` (de fábrica `no`): si se ve la terminal de un programa de Linux que abre su propia ventana. Sin
  ella, sus mensajes se guardan y salen solo si termina con error sin que se haya abierto ninguna ventana desde que se lanzó
  ([D-062](../decisiones/D-062.md); 2026-12-29, escrito, sin probar en la máquina real).
- `ventanas::orden::SALIR` sale del escritorio; si hay más ventanas que la de quien lo pide, antes pregunta
  ([D-062](../decisiones/D-062.md); 2026-12-29, escrito, sin probar en la máquina real).
- Esquinas redondas, borde con degradado, sombra, opacidad, desenfoque, animaciones y
  fondo en degradado, cada uno con su opción en `escritorio.*`.
- Cada cambio de la configuración se aplica al momento; si `configuracion` no
  está, valores de fábrica y un aviso.
- Ventanas hijas (`CREAR_HIJA`): los menús de un programa, sin marco, encima de
  todo lo de su madre, que pueden salirse de ella y se van con ella; con
  `AGARRE`, un clic fuera les pide cerrarse.
- Cada ventana puede poner su puntero (formas propias o imagen de hasta 64×64),
  capturar el ratón (fijo o confinado, solo mientras tiene el foco; la tecla del
  logotipo lo devuelve), pedir pantalla completa, minimizarse, enfocarse y que
  se la arrastre.
- Minimizar: clic del medio en el título o el atajo `minimizar`; vuelve la última con `restaurar` (de fábrica,
  `super+mayus+h`), y cualquiera desde «Programas», en la sección de su aplicación, o al enfocarla
  ([E-455](../errores/E-455.md); 2026-12-30, sin probar en la máquina real).
- Una ventana creada con `SIN_TERMINAR` nunca termina su proceso al cerrarla a
  la fuerza; con `SIN_MARCO` no lleva borde ni título.
- La barra dice `super` mientras la sesión tenga el super sudo levantado, si
  `ancla.aviso` está puesta (lo mira cada 2 s).
- `Suceso::Rueda` lleva renglones ya multiplicados por `raton.rueda`: quien lo
  recibe no le pone factor propio (E-235).
- Las ventanas se van al cerrarse la conexión por la que se crearon (aunque el
  programa caiga y sus hijos sigan con las suyas).
- Nunca espera a un programa que no lee: el suceso queda en su buzón y sale
  cuando hay lugar ([E-288](../errores/E-288.md)), y al que no atiende un segundo
  pedido de cerrar se le cierra la ventana y el proceso.
- En sus terminales, lo que no cabe hacia el programa (teclas, tamaño, ratón, pegado) se guarda en orden y sale
  cuando hay lugar ([E-288](../errores/E-288.md); 2026-12-23, sin probar en la máquina real).
- La consola que abre para los programas sin ventana elige con el ratón, copia con Ctrl+Mayús+C y pega con Ctrl+Mayús+V (`consola.rs`; [E-482](../errores/E-482.md); 2026-12-31,
  escrito, sin probar en la máquina real).
- Un programa quita los avisos que puso (`QUITAR_AVISO`), no los de otro. A quien dejó un canal se le dice qué acción se eligió y por qué se cerró (`cierre_de_aviso`) (2026-12-31,
  escrito, sin probar en la máquina real).
- Todo fallo se dice completo (D-035): en un aviso y en el registro; si el
  escritorio se corta, devuelve la pantalla, lo escribe en la consola y espera
  15 segundos antes de terminar, porque `sistema` limpia la consola al hacerlo.

**Lo que cuesta** (2026-12-23; escrito, sin probar en la máquina real):

- `MOSTRAR` se pide sin esperar el vsync: hasta su respuesta no se compone otro
  cuadro ni se mueve el cursor de la gráfica (el servicio no lo atendería), y se
  sigue atendiendo teclado, ratón y programas. Un fallo llega con la respuesta.
- Si la gráfica avisa cuando entra un cuadro, se pide con aviso y el servicio no se detiene; si un aviso no llega, se vuelve a `MOSTRAR`. Lo que se
  mueve se calcula para el vsync en que se va a ver (`Pantalla::a_la_vista_en`; [E-476](../errores/E-476.md); probado en la máquina real el 2026-12-30).
- Lo que gira o fluye solo y despacio avanza cada 30 ms, y no en cada cuadro ([E-477](../errores/E-477.md); probado en la máquina real el 2026-12-30).
- El estado de `sistema` y el de `ancla` se piden sin esperar; `ancla.aviso` se
  toma de la configuración ya leída mientras lleguen sus cambios.
- Al puente de la gráfica solo se le lleva lo del cuadro en curso (conserva lo
  anterior); la gráfica copia a cada superficie todo su daño pendiente.
- No se pinta el fondo ni los elementos que otro de encima tapa por completo,
  salvo que en la zona haya un desenfoque por rehacer, que lee los vecinos.
- El desenfoque sobre ventanas se rehace solo si cambió algo de lo que está debajo y su imagen reducida ya no es la misma.
- Un vidrio que se mueve solo ensucia lo que las ventanas de encima dejan ver de él (`Trasero::visto`); tapado, se detiene
  ([E-456](../errores/E-456.md); probado en la máquina real el 2026-12-30).
- `pintar` arma la lista de pasos en orden y la corta donde un desenfoque necesita ver compuesto lo de debajo. Cada parte se
  pinta por tiras en varios núcleos, igual que el remate y la copia a la pantalla ([E-451](../errores/E-451.md);
  probado en la máquina real (dicho por César el 2026-12-29)).

**Con la gráfica** (`compositor/`; [D-066](../decisiones/D-066.md), [E-465](../errores/E-465.md); probado en la máquina
real el 2026-12-30: 0,3 % de 230 432 cuadros tarde; los del cambio de espacio, [E-473](../errores/E-473.md)). En una gráfica GFX9 (`Taller::sirve`) cada cuadro lo dibuja ella:
- `grafica`: los mismos pasos que con el procesador (`Compositor::pasos`) hechos rectángulos, solo donde hay daño, y el remate (zoom,
  filtro, giro, escala, color) directo a la superficie que se va a mostrar. El fondo de pantalla, su versión desenfocada y las máscaras de
  esquinas, bordes, sombras y resplandor las calcula el procesador una vez.
- `taller`: lo que comparten las pantallas de una gráfica: el espacio (el de la conexión de la principal), la memoria, las imágenes subidas
  y las máscaras. De cada ventana o capa se sube solo lo que cambió: lo dice `Contenido::marca`, y quien cambie sus píxeles la ensucia.
- Los sombreadores están en `usuario/escritorio/sombreadores/` (C, para LLVM); `generar.sh` los pasa a palabras en
  `src/compositor/programas.rs`, que es lo que lleva la imagen: construir no los ensambla. Se cambian los dos a la vez, y con ellos las
  constantes que arma `grafica`.
- Cada punto se escribe las menos veces que se pueda ([I-142](../investigacion/propia/I-142.md)): la ventana y todas sus copias de estela son un solo
  dibujo (`Pincel::con_estela`, [E-473](../errores/E-473.md)), y lo difuminado con el contenido encima, otro (`Pincel::puesta`, `junta` dice dónde cabe).
  Un desenfoque no cuenta como «debajo» las ventanas del espacio que se cruza al cambiar ([E-475](../errores/E-475.md); probado en la máquina real el 2026-12-30).
- `Marca` recuerda hasta seis partes cambiadas de cada imagen, y se suben solo esas (probado en la máquina real el 2026-12-30).
- Antes de usarla pasa por casi todos los programas y compara lo que dejaron, punto por punto (`comprobar`).
- **Vuelta al procesador:** si la gráfica no es GFX9, si algo falla (con un aviso que dice qué; el mismo cuadro lo rehace el procesador), si
  la persona puso un programa de sombreado de pantalla, o en las pantallas de otra gráfica. Se vuelve a intentar cuando la gráfica se
  recupera, tres fallos como mucho. El camino del procesador se conserva entero.

**Mediciones** (`medida.rs`; [medicion](medicion.md), [D-065](../decisiones/D-065.md); probado en la máquina real el 2026-12-30). Los formatos están en
`comun::medicion`. Apagada, cada punto cuesta una lectura de memoria.
- Cada cuadro de cada monitor (`Cuadro`): lo que tarda cada parte por el reloj, lo que se pinta de cada cosa sumado entre hilos,
  cuánto se repintó, desenfoques, ventanas, espera a los demás hilos, qué estaba pasando y dónde del código se pidió lo más
  grande (`Danos::motivo`, con `track_caller`: quien envuelva a `agregar` o `todo` tiene que llevarlo o se culpa a él).
- La respuesta: del suceso más viejo de teclado o ratón, y de lo que entregó un programa, a que el cuadro queda a la vista.
- Los cuadros seguidos: ya había algo nuevo cuando entró el anterior; con el periodo del monitor dan los perdidos.
- Cada parte de la vuelta, lo que tarda en recibirse lo de cada ventana, los programas que se lanzan y las ventanas.
- La configuración de lo que se ve, al empezar a medir y cada vez que cambia.

**Wi-Fi** (`indicador_wifi.rs`): la barra muestra las barras de señal, apagado, sin tarjeta
o que algo falla, preguntando a [wifi](wifi.md) cada 2 s sin esperar; al pulsarlo abre la
ventana de redes, y un aviso dice cuando se conecta o falla.
- Dentro de una máquina virtual habla con [integracion](integracion.md): manda y recibe el
  texto del portapapeles y pone la primera pantalla al tamaño de la ventana del anfitrión.

**Datos móviles** (`indicador_modem.rs`): si hay un módem, la barra dice operador, señal y
si hay datos, o qué falta (SIM, PIN, red), preguntando cada 5 s sin esperar; al pulsarlo abre
su ventana, y un aviso dice cuando la SIM pide el PIN o el PUK. Ver [modem](modem.md).
**Teclado.** Las claves `teclado.*` valen al guardarse. El escritorio pinta la
ventana de candidatas abajo y al centro, avisa al cambiar de distribución,
anota `teclado.activa` y abre lo que pidan las teclas especiales (lanzador y
programas); las de reproducción van a la ventana con el foco y las de la máquina
las cumple [sistema](sistema.md). Lo que un método de entrada lleva compuesto se
le cuenta a la ventana con el foco (`Suceso::Preedicion`).

La barra muestra «BT» (y la menor batería de lo conectado) con Bluetooth
encendido (`indicador_bluetooth.rs`); pulsarlo abre la ventana de Bluetooth, que
también está en «Programas».

**Bloqueo** (`cerrojo.rs`): lo guarda [sistema](sistema.md). El escritorio pinta
encima de todas las pantallas lo que él le dice, no atiende teclado, ratón ni
acciones, y descarta las teclas anteriores a la apertura. Se pide también desde
el menú de salida.

## Todo se configura
[D-063](../decisiones/D-063.md); César lo probó el 2026-12-29 en la máquina real y salieron
[E-450](../errores/E-450.md) y [E-451](../errores/E-451.md). Con el arreglo lo volvió a probar ese día: la velocidad ya es usable
y no hay errores claros; quedan cosas poco fluidas, por pulir. De fábrica se ve y se comporta como antes; todo se puede apagar por separado, y apagado
no cuesta. Las claves y sus explicaciones están solo en la guía de [configuracion](configuracion.md).

- **Ventanas** (`gestor`, `acomodos`, `reglas`, `grupos`, `conducta`, `adornos`): mitades, maestro, columnas, una sola, rejilla
  y flotante, en general, por espacio o por monitor; espacios con número, con nombre, persistentes y especiales; reglas por
  programa, título, distribución y estado; grupos con pestañas, fijadas, seudomosaico, tragar la terminal, imán, urgentes;
  título, botones y su orden.
- **Atajos** (`atajos`, `acciones`, `gestos`): de teclado, ratón y rueda, con modos, secuencias, sostener, repetir y al soltar.
  `Accion` es lo que se puede pedir desde atajos, barras, paneles, widgets y órdenes.
- **Animaciones** (`animaciones`): un árbol de ramas; cada una hereda de la de arriba.
- **Efectos** (`compositor`, `efectos`, `sombreador`): bordes, sombras, resplandor, desenfoque, opacidad, oscurecer, zoom,
  filtros, luz nocturna y una expresión por punto. El remate (zoom, filtro, sombreador) va entre `pintar` y `presentar` y su
  memoria solo existe mientras se usa.
- **Fondos** (`fondo`): colores, imágenes, carpetas, animados y transiciones, por monitor y por espacio. Se abren en el hilo
  `fondos`, con una conexión propia con `archivos`.
- **Capas** (`capas`): barras, paneles, avisos, widgets y bloqueo pintan cada uno su imagen y el compositor las pone. Solo se
  repinta la que cambió. Los números de capa dicen de quién es: 1 barras, 2 paneles, 3 efectos (32 bits altos).
- **Barras** (`barras/`, `principal/barra.rs`): cuantas se quieran, en cualquier lado y monitor, con módulos en tres zonas;
  un módulo propio corre una orden. Cada dato se pide solo si un módulo puesto lo usa; `buses`, `red`, `sonido` y `camara` se
  leen en un hilo aparte. El mando del sonido (`sonido-mando`) `sistema` se lo da solo al escritorio.
- **Paneles**: `lanzador`, `salida`, `avisos` (con reglas, historial y centro), `indicador`, `inactividad`, `bloqueo` y
  `widgets` (partes, variables y expresiones acotadas).
- **Control por órdenes** (`control`, `principal/{control,mando}.rs`): `escritorio …` en el [intérprete](interprete.md). `opcion`
  valida como los archivos, solo admite claves personales y dura hasta recargar.

## Se toca libremente
Colores, medidas, rótulos y dibujo de la barra, los menús, los avisos y el
puntero.

## No tocar sin revisar
- `Pantalla::soltar`: la pantalla vuelve siempre a la consola.
- `Pantalla::presentar`: un daño pendiente por superficie y la memoria de video
  solo se escribe.
- `principal::ventanas::copiar`: medidas acotadas antes de tocar la memoria ajena.

## Dónde tener más cuidado
- Bloqueado, una pantalla sin su capa de bloqueo sale en negro opaco: nunca se ven las ventanas. Teclas, clics y órdenes no
  llegan a ellas; solo corren los atajos marcados `con_bloqueo`, y ninguno desbloquea.
- Quien oye los sucesos y no lee pierde los que no quepan: el escritorio no espera.
- Leer una superficie de video es lentísimo: el procesador compone en memoria normal, y la gráfica en la suya.
- Un efecto nuevo se hace en los dos caminos: `Obra` y `compositor/grafica`, con su sombreador.
- Con un cuadro en camino (`Pantalla::ocupado`), `video` no atiende nada: lo del puntero se apunta y se manda al contestar
  ([E-464](../errores/E-464.md)).
- El puente tiene que ser siempre igual a lo compuesto fuera del daño en curso:
  lo que lo ensucie (comprobar la copia, recuperar la gráfica) obliga a llevarlo
  entero (`puente_al_dia`).
- `Escena::tapa` solo puede dar lo que ese elemento escribe sin leer lo de
  debajo: si cambia cómo se dibuja una ventana, cambia con ella.
- El desenfoque de lo que hay sobre otras ventanas lee lo ya compuesto: su
  rectángulo entero tiene que repintarse cuando cambia algo dentro
  (`Compositor::preparar`).
- Lo que cambia dentro de una ventana, capa o hija se ensucia con `agregar_de` y su número; `agregar` es para lo que puede
  notar cualquiera, y rehace todos los desenfoques que toca.
- Al pintar una tira solo se lee: lo que haya que calcular o guardar (sombras, ventanas aparte) se hace antes, en `pasos`.
- Las medidas que ponen los paneles son mínimas: el relleno, la letra y los márgenes los decide la configuración.
- La memoria grande de un cuadro se conserva para el siguiente.
- Sin ratón o sin teclado todo lo de salir tiene que seguir alcanzable.
- Lo que el escritorio le pide a un servicio con `pedir` lo detiene entero mientras espera. Lo que dependa del medio se manda
  y se recoge después: las aplicaciones de Linux se agregan al menú, ya abierto, cuando llegan
  ([E-307](../errores/E-307.md); 2026-12-23, sin probar en la máquina real con una lista que tarde).

- Los daños de las demás pantallas, `Pantalla::extras` y las vistas del gestor van en el mismo
  orden: tras cualquier cambio de la principal va `revisar_otras`, que los rehace juntos.
- `MOSTRAR` en vsync detiene al servicio: con aviso no, y con más de una pantalla las demás
  se atienden antes que la principal.

### Lo que falta
- Lo del 2026-12-26: compila, sin probar en la máquina real.
- Con la gráfica: RDNA (sus sombreadores no están hechos), dibujar en una gráfica lo de las pantallas de otra y los programas de sombreado de
  la persona. La medición no separa ahí lo que se pinta de cada cosa.
- De la tecla a la pantalla la mediana es de 25 ms ([E-477](../errores/E-477.md)); por qué, sin medir.
- Con el procesador, la estela sigue siendo una pasada por copia.
- El contenido de una ventana se copia dos veces: de la memoria del programa a la del escritorio, y de ahí a la de la gráfica.
- La hoja de una ventana deformada se rehace en cada cuadro aunque su contenido no cambie: lleva dentro lo difuminado, que depende de dónde está.
- En la gráfica los desenfoques se guían por la misma cuenta que en el procesador, pero siempre se rehacen enteros.
- Escala por el punto más cercano y giro por procesador: a escalas no enteras las letras se ven
  disparejas. Los planos superpuestos de la gráfica no se usan.
- Una gráfica sin aviso de cambio: las demás pantallas esperan un cuadro por tiempo y pueden
  mostrar cortes, y la principal en vsync las frena.
- HDR solo lleva lo normal a 203 cd/m²: los programas no pueden dar contenido HDR, y ahí la gama
  no se aplica.
- Con 10 bits o HDR en la principal no se comprueba que la imagen no salga negra (E-272), ni se
  ha visto la pantalla de fallo del núcleo en ese formato.
- De D-063:
  - Barras de sonido (lo que suena no se puede leer todavía), bandeja de iconos y mando de reproductores (no existe en
    Nuvarok); fondos de video.
  - Captura y compartir pantalla, y con ellas la regla que lo prohíbe por ventana; perfiles de color; espejo entre monitores.
  - En las barras: iconos de aplicaciones en la lista de ventanas, monitor por nombre, semanas y vista de año en el
    calendario. `red` solo da datos con el super sudo.
  - En los paneles: temas de iconos, avisos mandados por programas de Linux, captura como fondo del bloqueo y margen de gracia.
    Los plazos de inactividad solo corren con el escritorio abierto.
  - Los filtros y el sombreador no tocan el puntero que dibuja la gráfica; con `cursor.de_la_grafica = no`, sí.
  - Punteros animados y consultas de reglas.

## Pruebas
Sección `escritorio` de `inicio`, sin tomar la pantalla: mosaico, daño, rejilla,
dibujo, atajos, lectura de opciones, manejo de ventanas, píxeles exactos de un
cuadro sin efectos, y el tiempo de componer 1920×1080 con tres ventanas
y todos los efectos (comprueba además que repintar por zonas deja los mismos
píxeles que el cuadro entero). Varias pantallas no tiene prueba. Con la pantalla y la entrada reales no hay
prueba automática: se prueba abriendo `escritorio`.
