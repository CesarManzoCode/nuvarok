---
id: comun
tipo: declaracion
capa: base
codigo: comun/
depende_de: []
decisiones: [D-011, D-029, D-030, D-031, D-035, D-059, D-065]
errores: [E-076, E-218, E-273, E-276, E-279, E-311]
zonas_protegidas:
  - ruta: comun/src/fuente.rs#glifos
    huella: ""
    motivo: "Tipografía propia: el cargador, el núcleo y el pánico dependen de que la geometría (8×16, línea base en la fila 12) no cambie."
  - ruta: comun/src/texto.rs#Consola
    huella: ""
    motivo: "La usan el cargador, el núcleo y el pánico sin candados ni memoria dinámica."
---

# comun

Código que comparten el cargador, el núcleo y los programas. Esta declaración
cubre `fuente`, `texto`, `elf`, `nombres`, `opciones`, `bloques`, `paridad` y `archivos`. `arranque` y `llamadas` están
declaradas con el núcleo (ver `nucleo`); `hibernacion`, en la declaración
[hibernacion](hibernacion.md).

## Qué hace y qué promete

### `paridad`
Aritmética de P y Q de RAID5 y RAID6 (cuerpo de 256 elementos, polinomio
0x11d, generador 2) sobre franjas de bytes, sin reservar memoria: sumar,
sumar con coeficiente, rearmar una con Q y rearmar dos. `sumar` va por palabras de 64 bits, con el resto byte a byte. El lugar de cada franja
en Q lo fija cada formato. La usan [btrfs](btrfs.md) y [raid](raid.md).

### `fuente`
Tipografía de mapa de bits propia de 8×16, dibujada glifo por glifo. Cubre
ASCII imprimible, Latin-1 (`0xA0`–`0xFF`), unos pocos signos más (— – • … → ←)
las cajas y bloques (U+2500–U+259F) y los demás signos del juego de líneas de
las terminales (trazados al compilar en `fuente/cajas.rs`), y un recuadro como
glifo de reemplazo. Los acentos se componen al compilar
sobre la letra base. Trazos de 1 píxel; mayúsculas de 10 píxeles; descendentes
bajo la línea base.

### `texto`
Dibuja texto sobre un framebuffer lineal sin memoria dinámica ni candados.
- `Lienzo`: framebuffer y color RGB convertido a su formato (RGB, BGR o
  máscaras). Todo el `unsafe` es escribir píxeles dentro de límites comprobados.
- `Consola`: rejilla de celdas en un búfer del dueño, con región
  (fila inicial y filas), escala 1 a 4, cursor, colores, `\n`, `\r`, `\t`,
  retroceso (`\x08` mueve el cursor atrás sin borrar), desplazamiento y `escribir_en`. El desplazamiento mueve celdas en
  memoria y dibuja solo las que cambian; nunca lee el framebuffer.
- `Consola::cambiar_lienzo` pasa la consola a otro framebuffer (otra
  resolución, formato o dirección) conservando las últimas filas y las columnas
  que caben, y redibuja todo si no está oculta.
- Secuencias, las de `usuario/entorno/src/terminal.rs`: colores
  `ESC[…m` (0, 1 = brillante, 7 y 27 = invertido, 30–37, 40–47, 90–97, 100–107,
  39 y 49), posición `H`, mover `A` `B` `C` `D`, borrar `J`, `2J` y `K`, y
  cursor visible `?25h`/`?25l` (apagado de fábrica). Las posiciones se cuentan
  dentro de la región y se recortan a ella. Una secuencia puede llegar partida
  entre escrituras. Una desconocida se consume entera sin mostrarla; una que se
  corta con otro `ESC` o un control deja paso a lo que sigue (E-218).
- `Consola::intercalar` escribe líneas completas por encima de lo que esté a medio
  escribir (todo lo que va desde el último salto de línea, aunque ocupe varias
  filas), que queda igual, con su cursor y sus colores
  ([E-273](../errores/E-273.md)). Si lo que está a medias llena la pantalla, escribe
  donde esté el cursor.
- El cursor visible es un dibujo sobre la pantalla, nunca una celda: se quita
  antes de cada cambio y se pone al final.
- `SinSecuencias(&str)`: el mismo texto sin las secuencias, para un registro.
- `Consola::reconstruir` retoma el cursor de `EstadoConsola` sobre el mismo
  framebuffer. La pantalla no se toca, pero las celdas empiezan vacías: lo
  escrito antes se ve hasta que el texto nuevo o un desplazamiento lo cubre.

### `elf`
Lee ELF64 little-endian para x86_64 sin memoria dinámica. `Elf::leer` valida
todos los límites antes de dar nada; después ningún acceso puede salirse del
archivo. Da cabeceras de programa y de sección, `simbolo_en`, las reubicaciones
de las secciones RELA que se cargan en memoria, el punto de entrada y el
tamaño de la imagen.

### `nombres`
Traduce nombres de símbolos de Rust (esquema «legacy» y esquema v0) a forma
legible escribiendo en un `core::fmt::Write`. Si no reconoce el formato, escribe
el nombre tal cual.

### `opciones`
Lee la línea de opciones de arranque: `opcion(texto, nombre)` y `bandera(texto, nombre)`,
las mismas para el cargador y el núcleo ([registro](registro.md)).

### `estadisticas`
Formato de las estadísticas del núcleo, sin memoria dinámica ni nada del
núcleo: constantes (`MAX_RUTA`, `MAX_SEGMENTOS`, `MAX_NOMBRE`,
`MAX_PROFUNDIDAD`), `tipo_valor`, `bandera_hijo`, `partir_ruta`, `Escritor`
(cuenta los bytes necesarios aunque no quepan) y `Lector`. Lo escribe el
núcleo y lo lee la biblioteca de usuario; ver [estadisticas](estadisticas.md).

### `bloques`
Interfaz general de un aparato de bloques, sin memoria dinámica ni nada del
núcleo. La implementan los manejadores de almacenamiento (la pieza [disco](disco.md)) y la usan los sistemas de archivos ([fat](fat.md), [ntfs](ntfs.md)).
- `AparatoBloques`: `tamano_bloque` (potencia de dos, al menos 512, fijo),
  `cantidad_bloques` (fija), `leer` y `escribir` de bloques enteros desde un
  número de bloque, `vaciar` (vuelve con todo lo escrito en el medio
  permanente) y `solo_lectura` (por defecto `false`). `escribir_despues` es para lo
  que ya está a salvo en un diario: `vaciar` no lo espera, `asentar` sí (por defecto
  son `escribir` y `vaciar`); `asentar_pronto` avisa que falta poco para pedirlo. Una caché puede dar
  `vaciar` por bueno sin haberlo terminado si garantiza el orden y dice aparte cuándo llegó
  ([archivos](archivos.md)). `ErrorBloques::Pendiente` no es un fallo: lo da solo a quien avisó que no
  esperaría, y la operación se repite entera.
- Contrato: el búfer mide `n * tamano_bloque` con `n >= 1` o es
  `LargoInvalido`; un rango que pasa del final es `FueraDeRango`; en los dos
  casos no se toca nada. Una lectura ve lo escrito antes aunque no haya
  llegado al medio. Un fallo propio del aparato es `Aparato(código)`, y quien
  implementa la interfaz declara sus códigos.
- `comprobar_pedido`: aplica el contrato y da el rango de bytes; sirve a
  cualquier implementación.
- `DiscoMemoria<B>`: aparato hecho de memoria (`B` es cualquier
  `AsRef<[u8]> + AsMut<[u8]>`), de lectura y escritura o de solo lectura
  (`nuevo_solo_lectura`, cuyas escrituras son `SoloLectura`), con cuenta de
  bloques leídos y escritos; `en_datos` devuelve la memoria.

### `archivos` (agregado el 2026-12-20)
Interfaz general de los sistemas de archivos del disco, sin memoria dinámica
ni nada del núcleo. La implementan los formatos (ext4, Btrfs, [ntfs](ntfs.md) y
[fat](fat.md)) y la usa el servicio [archivos](archivos.md) sin saber cuál hay
debajo.
Es una pieza del sistema ([D-030](../decisiones/D-030.md)): no agrega
llamadas al núcleo. El contrato completo está en el comentario del módulo
`comun/src/archivos.rs`; aquí el resumen.
- Tipos: `Nodo` (u64), `TipoNodo`, `Aparato` (mayor y menor), `Permisos`
  (los doce bits del modo clásico: `rwx` de dueño, grupo y otros, fijar
  usuario, fijar grupo y pegajoso), `Tiempo` (segundos con signo y
  nanosegundos desde 1970-01-01 UTC), `Atributos`, `Cambios` (todo opcional),
  `EntradaDirectorio`, `InfoVolumen` con `Etiqueta` (sin memoria dinámica),
  `OpcionesMontaje` (solo lectura, no actualizar acceso, comienzo de la última sesión) y `Capacidades`
  (banderas: enlaces duros y simbólicos, permisos, dueños, mayúsculas,
  creación, acceso, tiempos finos, aparatos, tuberías, enchufes, borrar
  abiertos, huecos, renombrar atómico, bits especiales, registro, revivir
  huérfanos).
- Atributos extendidos en el rasgo: `listar_extendidos`, `leer_extendido` y
  `fijar_extendido` (`None` quita), con implementación por omisión que da
  `NoSoportado`. `REVIVIR_HUERFANOS`: `enlazar` admite un nodo sin nombres que
  sigue vivo.
- `ErrorArchivos` (25 casos, con `nombre()` y `Display` que dice todo el
  detalle, también `Corrupto { texto, numero }`, `Bloques(ErrorBloques)` y
  `CuotaExcedida { grupo }`, agregado el 2026-12-21 para los límites de
  cuota de un volumen, que el servicio `archivos` pasa con el código 28 y el
  grupo de detalle).
- Credenciales y permisos de archivos: `Credencial` (usuario, grupo, hasta
  `MAX_GRUPOS` adicionales, marca `todos_los_permisos`), `Acceso`, `Clase`,
  `clase_de` y `permite` (dueño/grupo/otros; la credencial con todos los
  permisos pasa todo salvo ejecutar un archivo sin ningún bit de ejecución);
  `puede_cambiar_permisos`, `permisos_al_cambiar`, `puede_cambiar_dueno`,
  `permisos_al_cambiar_dueno`, `puede_cambiar_tiempos`, `comprobar_cambios`,
  `puede_quitar_entrada` y `comprobar_quitar_entrada` (con la regla del bit pegajoso; la segunda dice el motivo, [E-311](../errores/E-311.md)), `puede_crear_entrada`,
  `propiedad_de_nodo_nuevo` (herencia de grupo) y `comprobar_nombre`.
- Rasgo `SistemaArchivos` (se usa como `dyn`): por número de nodo y nombres de
  una componente; raíz, capacidades, información del volumen, `poner_hora`
  (el formato no tiene reloj), `asegurar` (la barrera de un solo nodo; por omisión, `vaciar`), `poner_credencial` (método con implementación
  vacía por omisión: quién pide las operaciones que siguen, para lo que depende
  de quién opera, como la reserva de ext4; el formato no comprueba permisos con
  ella; el árbol de nombres la llama antes de cada operación que modifica y de
  llevar lo diferido, con la credencial de quien escribió), `vaciar` (barrera), `buscar` (atiende `.` y
  `..`), `atributos`, `cambiar_atributos`, `leer`, `escribir`, `truncar`,
  `crear` (con `NodoNuevo`), `crear_simbolico`, `leer_simbolico`, `enlazar`,
  `desenlazar` y `quitar_directorio` (devuelven `Desenlace`: el nodo sin
  enlaces queda huérfano hasta `liberar`), `renombrar` (reemplazo atómico) y
  `leer_directorio` (posiciones opacas, función de entrega que puede cortar,
  `LecturaDirectorio`).
- Contrato de montaje de cada crate de formato (no es una función de
  `comun`): `Volumen<B: AparatoBloques>`, `montar(aparato, OpcionesMontaje)`,
  `reconocer(&mut aparato) -> bool` y `Volumen::en_aparato`.
- Decisiones de diseño de la pieza: el formato
  no comprueba permisos, solo `SoloLectura`; los nodos desenlazados se
  conservan huérfanos hasta `liberar`, así el árbol de nombres borra de
  verdad los que seguían abiertos; el formato recibe la hora con `poner_hora`;
  `buscar` atiende `.` y `..` porque solo el formato sabe el padre de un
  directorio.

### `hibernacion`
Formato de la imagen de hibernación y de su partición, sin memoria dinámica
ni nada del núcleo: lo comparten el núcleo, el cargador y el programa que
escribe la imagen. `GUID_PARTICION`, firmas, `Encabezado` (`leer`,
`como_bytes`, `crc_calculado`, `sellar`, `validar`), `EntradaIndice`,
`Buzon`, CRC32 (`crc32_iniciar`, `crc32_continuar`, `crc32_terminar`,
`crc32`), `suma_pagina`, `TramoMapa` con las huellas del mapa de memoria
(`huella_acpi`, `huella_ejecucion`, `huella_reservada`) y
`paginas_de_pantalla`. Detalle y zona protegida en
[hibernacion](hibernacion.md).
### `volcado`
Formato del volcado de memoria de un fallo del núcleo (cabecera de 128
bytes, tabla de secciones, `CpuVolcado`, `CadenaTablas`, `HiloVolcado`,
sumas de verificación), su lector `Volcado::analizar` y su escritor
`Escritor`. Lo describe la declaración [volcado](volcado.md).

### `llamadas` (agregado el 2026-12-20)
Al final, sin mover nada: llamadas 242 a 246 (`SeguridadLeer`,
`SeguridadSuscribir`, `SeguridadInfo`, `SeguridadProbar`, `HiloPilaSombra`)
con `CANTIDAD_LLAMADAS` = 247, `TipoRecurso::Seguridad` (13),
`paquete::SEGURIDAD` (11), `papel::VOLCADO_PREVIO` (12), `EventoSeguridad`
(64 bytes), `evento_seguridad::*`, `InfoSeguridad` (200 bytes),
`info_seguridad::*`, `prueba_seguridad::*`, `InfoPilaSombra` y
`TESTIGO_AVISO_PILA_SOMBRA`. Ver [seguridad](seguridad.md) y
[pila-sombra](pila-sombra.md). `arranque::InfoArranque.registro_previo`
describe ahora la región persistente entera (registro y volcado).

Agregado el 2026-12-22: 270 a 273 (`AnclaInfo`, `AnclaLevantar`, `MsrLeer`,
`MsrEscribir`) con `proteccion_base::*` ([nucleo-ancla](nucleo-ancla.md)), 274
`ConsolaInfo`, `CANTIDAD_LLAMADAS` = 278 y `evento_seguridad::ANCLA` (11).

Agregado el 2026-12-25: 285 a 287 (`AparatoRanura`, `AparatoBarTamano`,
`AparatoVirtuales`) con `InfoRanura` (24 bytes), `InfoBarRedimensionable` (32),
`InfoFuncionesVirtuales` (16), `operacion_ranura`, `clase_ranura`,
`capacidad_ranura`, `estado_ranura`, `RANURA_FORZAR`, `CONSULTAR_VIRTUALES`,
`senales::EXPULSION` (bit 12), `evento_aparato` 11 a 13 y `CANTIDAD_LLAMADAS` =
294 ([aparatos](aparatos.md)).

**`medicion`**: el formato de la grabación de mediciones (registros del núcleo, notas de los programas, trozos y segmentos en el disco o la USB) y lo que `sistema` le pide al grabador, que comparten el núcleo, la biblioteca, `inicio` y [leer-mediciones](leer-mediciones.md).

## Se toca libremente
- Los dibujos de glifos, mientras sigan en la geometría de 8×16.
- La implementación interna de cada módulo, mientras la API pública no cambie.

- `archivos`: agregar métodos al rasgo con implementación por defecto. Cambiar
  una firma, un caso de `ErrorArchivos` o una regla de permisos obliga a
  revisar a cada formato y al servicio `archivos`.
- `bloques`: agregar métodos con implementación por defecto. Cambiar el
  contrato de `AparatoBloques` obliga a revisar a cada implementación y a
  cada sistema de archivos.

## No tocar sin revisar
- `comun/src/fuente.rs#glifos`: la geometría que usan todas las pantallas.
- `comun/src/texto.rs#Consola`: se usa también en el pánico, donde no hay
  candados ni memoria dinámica.

## Dónde tener más cuidado
- `Lienzo::nuevo` es `unsafe`: la dirección debe cubrir `Pantalla.tamano` bytes
  mapeados con escritura.
- Los píxeles son de 4 bytes en los tres formatos.
- El esquema v0 de `nombres` solo cubre rutas, genéricos y tipos sencillos;
  lo demás se escribe sin traducir.
- Convención de llamada: un valor de éxito en `rax` nunca usa el bit 63; lo
  que puede ocupar los 64 bits vuelve en `rdx` con `rax = 0` (E-017). Toda
  propiedad numérica mide 8 bytes y la interfaz lo dice en cada una (E-018).

## Pruebas
`inicio` (sección «interfaz de sistemas de archivos», `pruebas/archivos.rs`) comprueba sin tocar ningún disco: bits de `Permisos`, orden de `Tiempo`, `Etiqueta` y `Capacidades`; `permite` con dueño, grupo adicional y otros; la credencial con todos los permisos (incluida la excepción de ejecutar); cambios de permisos, dueño, grupo, tiempos y tamaño; bit pegajoso y herencia de grupo; nombres y los 23 errores; y cada operación del rasgo usado como `dyn` sobre un volumen de prueba en memoria (no es un formato), incluido solo lectura.

La sección «ancla: protecciones de la base» (`pruebas/ancla_base.rs`) arma una
`Consola` sobre una pantalla en memoria y compara celdas, cursor y píxeles tras
cada secuencia: de una vez, de a un carácter y con el cursor visible.

Las comprobaciones automáticas están apagadas ([D-038](../decisiones/D-038.md)).
La prueba real es arrancar: el cargador y el núcleo muestran texto con acentos y
colores, y el pánico muestra la cadena de llamadas con nombres legibles.
