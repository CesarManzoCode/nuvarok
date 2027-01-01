---
id: memoria
tipo: declaracion
capa: base
codigo: nucleo/src/memoria/
depende_de: [nucleo, comun, cpu, sinc, registro, tareas, objetos, avisos, fallos, reloj, azar, medicion, pila-sombra, seguridad, nucleo-ancla]
decisiones: [D-021, D-029, D-035, D-045]
errores: [E-238, E-241, E-266, E-286, E-287, E-291, E-461, E-478, E-490]
zonas_protegidas:
  - ruta: nucleo/src/memoria/fisica.rs#Marco
    huella: ""
    motivo: "Metadatos por marco de 32 bytes con campos compartidos según el estado; el asignador, el montón y la segunda mitad dependen de su forma."
  - ruta: nucleo/src/memoria/tlb.rs#LoteTlb
    huella: ""
    motivo: "Libera marcos solo después de que todas las CPU confirmaron el vaciado del TLB; cambiarlo abre usos tras liberar entre CPU."
  - ruta: nucleo/src/memoria/paginas.rs#iniciar
    huella: ""
    motivo: "Arma la tabla maestra con las 256 entradas de la mitad alta presentes; todos los espacios comparten esas entradas."
  - ruta: nucleo/src/memoria/objeto.rs#guardar_pagina
    huella: ""
    motivo: "Saca una página anónima hacia un respaldo: la marca `GUARDANDO` se pone y la página se quita de todas las tablas, con el TLB vaciado, antes de publicar el pedido. En otro orden se guarda un contenido que un programa todavía está cambiando y se pierde esa escritura."
  - ruta: nucleo/src/memoria/respaldo.rs#Mapa
    huella: ""
    motivo: "Cuenta de referencias de cada ranura y su paso por `por soltar`: una ranura se reparte otra vez solo después de entregado su `SOLTAR`. Repartirla antes deja que el programa borre la página nueva; una referencia de menos entrega a alguien la memoria de otro."
---

# memoria

Memoria del núcleo, escrita el 2026-12-19 en dos mitades. La primera:
memoria física, tablas de páginas, PCID, TLB, montón, zona virtual del núcleo
y protección de la imagen. La segunda, sobre esa base: objetos de memoria,
espacios de usuario, fallos de página, copia al escribir, paginadores y
presión de memoria (sección «Segunda mitad»). El 2026-12-23 se le bajó el
costo sin cambiar lo que recibe ni lo que entrega (las partes lo dicen donde
toca); está escrito, sin probar en la máquina real.
Investigación de base: [I-009](../investigacion/externa/I-009.md) e
[I-006](../investigacion/externa/I-006.md) (parte 3).

## Qué hace y qué promete

Escrito en Rust sin dependencias ([D-029](../decisiones/D-029.md)); se tomaron
principios de los grandes, no código ([D-045](../decisiones/D-045.md)). Toda
invariante rota (doble liberación, liberar un marco fijado, liberar con otro
orden, un `LoteTlb` descartado sin vaciar) se detiene con un mensaje completo
en vez de seguir corrompiendo ([D-035](../decisiones/D-035.md)).

### Iniciación (`memoria/mod.rs`)
Orden que sigue el integrador en la CPU de arranque:
1. `fijar_mapa_directo(&InfoArranque)`: lo primero; desde ahí funciona
   `fisica_a_virtual`.
2. `iniciar(&InfoArranque) -> Result<(), Error>`: antes que cualquier pieza
   que reserve memoria. Copia y normaliza el mapa del cargador (ordenar,
   alinear, resolver traslapes a favor del tipo más restrictivo, fusionar),
   arma la memoria física, la tabla maestra, PCID, la zona del núcleo y el
   montón, y aplica W^X. Desde aquí funciona `alloc`.
3. `por_cpu_listo()`: cuando `cpu::percpu` funciona en la CPU de arranque.
   Antes, todas las estructuras por CPU de la memoria usan las de la CPU 0.
4. `iniciar_cpu()`: en cada CPU secundaria, con su por-CPU listo y la tabla
   maestra (`paginas::raiz_nucleo()`) ya cargada en CR3.
5. `retener_rango(DirFisica, largo)` por cada dato del arranque que sigue en
   uso (ELF del núcleo; los programas del paquete los retiene y devuelve `programas::iniciar`, que va antes) y luego
   `liberar_datos_arranque()`, que libera `Recuperable` y `DatosArranque` y
   quita de la maestra la mitad baja heredada del cargador. Después no se lee
   más `InfoArranque`. `liberar_rango_retenido` devuelve lo retenido;
   `liberar_acpi_recuperable()` libera `AcpiRecuperable` cuando `acpi` termina.
6. `presion::iniciar() -> Result<(), Error>`: cuando `tareas` ya crea hilos
   del núcleo; arranca el hilo de recuperación de páginas.

Tipos y funciones: `DirFisica(u64)`, `DirVirtual(u64)`, `NumeroMarco(u64)`
con alineaciones y conversiones; `PAGINA`; `fisica_a_virtual`,
`virtual_a_fisica_directa`, `esta_en_mapa_directo(DirFisica, largo)` (todo el
rango es RAM: cualquier tipo salvo `Mmio`, `Pantalla` y `Reservada`),
`toca_mapa_directo`, `mapa()`; `estadisticas() -> EstadisticasMemoria`
(`total`, `libre`, `nucleo`, `tablas_paginas`, `monton_en_uso`, `recuperable`,
en bytes).

### Memoria física (`fisica.rs`)
- Metadatos: un arreglo de `Marco` (32 bytes) por tramo continuo de RAM,
  sacado al iniciar del tope de la memoria libre más alta. `Marco` lleva
  estado (`Libre`, `CacheCpu`, `Nucleo`, `TablasPaginas`, `Monton`,
  `ObjetoMemoria`, `Fijada`, `Reservada`, `Arranque`, `Retenida`,
  `Emergencia`), orden, banderas (bit 15 de la lista; 0..14 del dueño),
  referencias, fijaciones, desplazamiento (`u32`, página dentro del objeto),
  dos enlaces de lista y `dueno` (`u64` opaco). Se administran hasta 2^32 - 1
  marcos (16 TiB).
- Asignador por compañeros con órdenes 0..=10 (bloques de hasta 4 MiB) en dos
  zonas: `Dma32` (bajo 4 GiB) y `Normal`; `Normal` cae a `Dma32` solo si se
  agotó. Listas por CPU de páginas de orden 0 que se reponen y devuelven de a
  32. Reserva de emergencia de 1024 páginas (o 1/64 de lo libre) que solo
  entrega `reservar_pagina_emergencia`, y que se rellena con lo que se libera.
- Una cabeza deja `Libre` con el candado de su zona tomado: es lo que miran sus compañeros ([E-461](../errores/E-461.md)).
- Nunca se entregan la página 0 ni nada bajo 1 MiB. Liberar no pone a cero.
- API: `reservar(orden, Zona)`, `reservar_pagina()`, `reservar_pagina_cero()`,
  `reservar_pagina_emergencia()`, `reservar_contiguas(paginas, Zona,
  alineacion)` (DMA; por encima de 4 MiB recorre los metadatos con la zona
  tomada), `reservar_contiguas_bajo(…, tope)` (además, todo por debajo de
  `tope`; con tope busca siempre desde abajo recorriendo los metadatos; no es
  una zona: los demás pedidos no cambian; lo usa `MemoriaContigua` con
  `CONTIGUA_BAJA_2G`), `liberar(dir, orden)`, `liberar_pagina(dir)`,
  `liberar_contiguas(dir, paginas)`, `cambiar_estado(dir, paginas, estado)`,
  `marco(dir) -> Option<&'static Marco>`, `drenar_listas_cpu()`,
  `memoria_total()`, `memoria_libre()`, `estadisticas()`.
- Para la instantánea de la hibernación (CPU detenidas, sin candados):
  `recorrer_tramos(f(primer_pfn, paginas))` recorre los tramos de RAM
  administrada y `estado_pfn(pfn) -> Option<EstadoMarco>` lee el estado de un
  marco sin candados (declaración [hibernacion](hibernacion.md)). Un estado
  nuevo de `Marco` que guarde datos debe agregarse a la lista de estados que
  copia la hibernación.
- `ListaMarcos`: lista doble de marcos sin memoria propia, con los enlaces del
  `Marco`; la usan el asignador, el montón y la usa la segunda mitad.
- Buscar el tramo de un marco (en toda reserva y liberación) prueba primero el
  tramo con más páginas, donde están casi todos, y solo si no es ese hace la
  búsqueda binaria.

### Nodos (`nodos.rs`)
[I-062](../investigacion/externa/I-062.md), sección 5. SRAT, SLIT, HMAT y MSCT dan los nodos (hasta 56), su memoria, sus CPU y la distancia
entre ellos; sin SRAT hay uno, y todo sigue como sin esta parte. Con varios, cada nodo tiene sus zonas y su parte del montón, se
reserva del nodo de la CPU que pide y después del más cercano, y lo que se libera vuelve a su nodo.
`Politica` dice otra cosa para un hilo o un objeto: `Preferir`, `Atar` (falla con `SinMemoria` si sus nodos se acaban) o `Intercalar`
página a página. La del objeto manda sobre la del hilo. La fija `MemoriaPolitica` (291); vale para las páginas nuevas.

### Tablas de páginas (`paginas.rs`)
- `TablaPaginas`: `TablaPaginas::nucleo(|maestra| ...)` (la maestra con su
  candado), `nueva_usuario()`, `raiz()`, `mapear`, `mapear_grande` (2 MiB y
  1 GiB), `desmapear -> Option<(DirFisica, entrada)>`, `traducir`,
  `proteger`, `entrada_mut` (bits accedida y sucia, y estados propios en
  entradas no presentes), `dividir`, `recorrer`, `liberar_tablas_vacias`
  (con un `LoteTlb`) y `destruir` (también al soltarla).
- Ranuras del PML4 compartidas entre raíces (zonas de un espacio, ver
  «Espacios»): `entrada_raiz(i)`, `preparar_entrada_raiz(i)` (crea la tabla
  de nivel 3 si falta y devuelve la entrada), `compartir_entrada_raiz(i,
  entrada)` (`unsafe`: apunta la tabla de nivel 3 de otra raíz),
  `soltar_entrada_raiz(i)` (la quita sin liberarla) y
  `liberar_tablas_vacias_bajo_raiz` (poda solo los niveles 2 y 1: las
  entradas del PML4 de la mitad baja nunca se quitan).
- La maestra es una copia propia de las tablas del cargador con las 256
  entradas de la mitad alta siempre presentes; cada tabla de usuario las copia
  al nacer. Una tabla de usuario no puede tocar la mitad alta.
- Toda hoja de la mitad alta es GLOBAL; en la mitad alta no hay W+X. Las
  tablas intermedias de usuario llevan usuario+escritura; el control va en la hoja.
- `Permisos` (`LEER` implícito, `ESCRIBIR`, `EJECUTAR`, `USUARIO`, `GLOBAL`);
  `comun::llamadas::Cache` se traduce a PWT/PCD/PAT según `comun::arranque::pat`.
- `recorrer` y las podas miran en cada nivel solo las entradas que tocan el
  rango pedido.
- `TablaPaginas` no es `Sync`: la protege su dueño.

### PCID (`pcid.rs`) y TLB (`tlb.rs`)
- PCID por CPU con generaciones: cada CPU entrega PCID nuevos en orden; uno
  nuevo se carga sin vaciar; al agotarse los 4095 sube la generación y vacía
  una vez. 16 ranuras por CPU recuerdan espacios recientes.
  `cargar_espacio(raiz, id_espacio) -> bool` (si hubo vaciado),
  `espacio_actual()`, `activo()`. `ID_NUCLEO = 0` es la maestra.
- `vaciar_local`; `vaciar_nucleo(inicio, fin)` a todas las CPU; más de 32
  páginas vacía todo. `LoteTlb` junta rangos y marcos y libera los marcos solo
  tras la confirmación de todas las CPU: `ejecutar_nucleo` y
  `ejecutar_espacios(espacios)`, que recibe todas las raíces que ven las
  tablas cambiadas (U y G, o la U de cada proceso de una zona anfitriona) y las
  vacía juntas: una sola IPI por cada 16 raíces, a las CPU que tienen cargada
  alguna, e invalidación diferida (ranura vieja) en las demás.
- A quién se avisa lo dice el estado de PCID de cada CPU, leído con su candado,
  y no la máscara del espacio (que solo comprueba que nadie lo tenga cargado al
  destruirlo).
- **Tablas separadas** (solo si el procesador sufre Meltdown; las decide
  [cpu](cpu.md)): cada raíz ocupa 8 KiB alineados, la del núcleo y después la de
  usuario, que comparte la mitad baja y del núcleo solo tiene lo que
  `paginas::exponer_a_usuario` le puso. El bit 11 del PCID separa las dos, y vaciar
  una página vacía también el PCID de usuario. 2026-12-25: está escrito, sin probar en
  la máquina real.

### Memoria dañada
`apartar_danada(pagina)`: si la página es de un objeto de memoria la retiene para
siempre con una referencia de más y la bandera `DANADA`. Las demás solo se
registran (ver [errores](errores.md)).

### Montón (`monton.rs`)
- Asignador global: clases de 16 a 4096 bytes con losas de una página (los
  datos de la losa viven en su `Marco`), cargadores por CPU de 32 objetos,
  losas vacías devueltas al pasar de 2 por clase, bloques grandes del
  asignador por compañeros hasta 4 MiB. Ante falta de memoria devuelve nulo.
  `estadisticas() -> EstadisticasMonton`.
- El núcleo usa `Box::new` solo para estructuras pequeñas; lo que depende de
  un programa usa `try_reserve`. El camino de falta de memoria del núcleo es la
  reserva de emergencia.

### Zona del núcleo (`zona_nucleo.rs`)
- Primer TiB de la zona para pilas, el resto general; cada rango lleva una
  página de guarda sin mapear delante.
- `reservar_pila(paginas) -> Result<PilaNucleo>` (1..=256 páginas sueltas;
  `base`, `paginas`, `tope`, `contiene`, `es_guarda`; se libera al soltarla),
  `mapear_mmio(DirFisica, largo, Cache) -> Result<DirVirtual>` (respeta el
  desplazamiento dentro de la página; rechaza caché distinta de normal sobre
  RAM del mapa directo), `desmapear(DirVirtual, largo)`,
  `es_guarda_de_pila(DirVirtual)` (usable desde un manejador de fallos).
- `Seguida::nueva(largo)`: bytes en cero, seguidos solo en direcciones y sobre
  páginas sueltas, para lo que pasa de los 4 MiB del montón; se usa como `[u8]` y se
  libera al soltarla ([E-266](../errores/E-266.md)).

### Protección (`proteccion.rs`)
Al iniciar: imagen con texto R+X, solo lectura R y datos RW sin ejecución
(partiendo hojas grandes si hace falta), mapa directo sin ejecución, ninguna
hoja W+X en la mitad alta, GLOBAL en toda la mitad alta y CR0.WP encendido.
Corrige y cuenta cada corrección. En la zona UEFI (la mapea el cargador con
W^X; la usa `efi`) solo se pone GLOBAL; sus permisos no se tocan y una hoja
W+X ahí solo se informa.

### Lectura sin esperar para estadísticas
`memoria::estadisticas_sin_esperar()` da las mismas cuentas que
`estadisticas()` sin tomar el candado del montón (`monton_en_uso` queda en 0);
`presion::revisiones()` cuenta las revisiones de presión. Los usa
[estadisticas](estadisticas.md).
### Pila sombra, canario del pie y eventos de seguridad
- `zona_nucleo::reservar_pila`: si la pila sombra del núcleo está elegida,
  la pila lleva debajo su pila sombra del mismo tamaño
  (`[guarda][pila sombra][guarda][pila]`), mapeada con `Permisos::PILA_SOMBRA`
  y con el testigo del supervisor en su última palabra
  (`PilaNucleo::token_sombra`, `rango_sombra`). La palabra más baja de toda
  pila lleva el canario del pie (`canario_intacto`, `valor_pie`). Ver
  [pila-sombra](pila-sombra.md) y [seguridad](seguridad.md).
- `paginas`: `Permisos::PILA_SOMBRA` se traduce a R/W = 0 y D = 1.
- `espacio`: `mapear_pila_sombra` y `desmapear_pila_sombra` para la pila
  sombra de usuario (la opción `OPCION_PILA_SOMBRA` del mapeo); un pedido
  escribible y ejecutable a la vez se niega y anota el evento `W_X`.
- `fallo`: los fallos de página por NX, SMEP y SMAP anotan su evento de
  seguridad; la recuperación de copias de usuario cambia el `rip` con
  `pila_sombra::cambiar_rip_de_marco`.

## Se toca libremente
Los cuerpos de las funciones mientras cumplan esta hoja y los contratos de
`nucleo`; las constantes de ajuste (`LOTE_CPU`, `MAXIMO_CPU`,
`RESERVA_EMERGENCIA`, `CAPACIDAD`, `LOTE`, `MAX_VACIAS`, `UMBRAL_PAGINAS`,
`RANURAS`, `MAX_ESPACIOS`; en la segunda mitad `RAFAGA_PAGINADOR`,
`VENTANA_PAGINADOR`, `VECINAS` (mientras quepa en una tabla de nivel 1), `PAGINAS_POR_TRAMO`,
`GUARDA`, `MAX_REGIONES`, `INTENTOS_AZAR`, `TRAMO_PROVEER` y las de
`presion.rs`) según lo que digan las mediciones.

## No tocar sin revisar
- `Marco` (`fisica.rs`): 32 bytes y el uso de cada campo por estado; el
  asignador, el montón y la segunda mitad dependen de esa forma.
- `LoteTlb` (`tlb.rs`): ningún marco vuelve al asignador antes de que todas
  las CPU confirmaron el vaciado.
- `paginas::iniciar`: la maestra tiene las 256 entradas de la mitad alta y
  nunca cambian; si faltara una, un mapeo del núcleo no se vería en todos los
  espacios.
- El formato de las entradas del árbol de un objeto (`objeto::entrada`) y el
  uso de `Marco::referencias` (cantidad de árboles de objetos que tienen el
  marco): la copia al escribir, la recuperación y `PaginadorProveer` dependen
  de que un marco con una sola referencia sea solo de un objeto.

## Dónde tener más cuidado
- **Orden de candados:** rangos de la zona del núcleo → tabla maestra (o tabla
  del espacio) → cargadores del montón de la CPU → clase del montón → lista de
  marcos de la CPU → zona física. La reserva de emergencia, el estado de PCID
  de cada CPU y el candado del arranque son hojas (el del arranque toma zonas
  adentro).
- **Nunca se espera una IPI con un `Candado` tomado** (apaga interrupciones y
  otra CPU puede estar girando por él sin atender la IPI): se suelta el
  candado y después se ejecuta el `LoteTlb`.
- **Entre elegir a qué CPU se avisa y que todas confirmen no puede haber cambio
  de CPU:** `LoteTlb` lo hace con las interrupciones apagadas. Hasta el
  2026-12-23 no lo hacía: un hilo que cambiara de CPU en medio dejaba sin vaciar
  la que había contado como suya, con traducciones de marcos ya liberados
  ([E-286](../errores/E-286.md)).
- `cpu::ipi::llamar_en(.., esperar = true)` tiene que atender las llamadas que
  le lleguen mientras espera; si no, dos CPU que se vacían una a la otra se
  bloquean.
- Las tablas del cargador deben estar en `DatosArranque` (el contrato de
  `arranque`): los metadatos se sacan de la memoria `Libre` antes de cambiar
  de tabla, y si el cargador dejara tablas vivas en `Libre` se pisarían.
- La mitad baja de la maestra conserva la identidad del cargador hasta
  `liberar_datos_arranque`: hasta entonces un puntero nulo del núcleo podría no
  fallar.
- Los identificadores de espacio nunca se reutilizan; si se reutilizaran, una
  ranura de PCID vieja podría darle a un espacio nuevo traducciones de otro.
- `reservar_contiguas` de más de 4 MiB recorre metadatos con la zona tomada y
  las interrupciones apagadas: se pide temprano.

- Una página de pila sombra no puede tener el bit de escritura: cualquier
  camino que cambie permisos (proteger, copia en escritura, paginadores) debe
  respetar `PILA_SOMBRA` y no tratarla como página de datos.

## Pruebas
Las comprobaciones automáticas vienen apagadas ([D-038](../decisiones/D-038.md)).
En el arranque en la máquina de César:
- `iniciar` escribe en el registro los MiB administrados, libres y por
  recuperar, la cantidad de regiones y segmentos, el tamaño de los metadatos,
  la reserva de emergencia y si hay PCID.
- `proteccion` informa cada corrección de W^X, GLOBAL, NX del mapa directo y
  CR0.WP; cero correcciones es lo esperado si el cargador mapeó bien.
- Cada invariante rota se detiene con el marco, la dirección y el estado.
- El programa `inicio` puede comparar `memoria::estadisticas()` antes y después
  de reservar y liberar pilas, mapeos MMIO y objetos del montón: todo vuelve a
  su valor.

## Segunda mitad

### Objetos de memoria (`objeto.rs`, `arbol.rs`)
- `ObjetoMemoria` (implementa `Objeto`, tipo `Memoria`) estilo VMO (I-009
  sección 6). Clases: **anónima** (páginas en cero por demanda,
  `nueva_anonima(tamano, redimensionable)`, cargada al grupo del proceso
  actual; `nueva_anonima_de(tamano, redimensionable, grupo)` la carga al
  grupo dado o a ninguno), **paginada** (contenido de un
  `Paginador`), **física** (`nueva_fisica(DirFisica, largo, administrada)`, rango que no es
  RAM administrada, MMIO o framebuffer; con `administrada`, también RAM del
  núcleo si el rango entero está en el mapa directo, sin fijar, contar ni
  liberar sus marcos y solo con caché normal; `nueva_fisica_nucleo` para marcos que
  el núcleo garantiza, como la página de tiempo), **contigua**
  (`nueva_contigua(largo, Zona, tope)`, en cero, para DMA, cargada entera al
  crearla) y
  **rebanada** (vista de un rango de otra, comparte sus páginas).
- Páginas por número en un árbol radix propio (`ArbolPaginas`): nodos de una
  página física (512 entradas, hasta 4 niveles, 2^32 páginas por objeto)
  pedidos con `reservar_pagina`, así una falta de memoria es `SinMemoria` y no
  un pánico (un `BTreeMap` reserva sin poder fallar); recorrer rangos salta
  subárboles vacíos. Cada entrada guarda el marco y su estado: presente,
  copiar (compartido con otro objeto), sucia, en escritura de vuelta, pedida
  al paginador, bloqueada, fallida (con el código de error), guardándose (con
  el número del vuelo), guardada (con el respaldo y la ranura, sin marco) y
  guardada y pedida.
- Contabilidad: cada página con entrada (también las compartidas por copia
  al escribir) y cada nodo del árbol se cargan al `Grupo` del proceso que
  creó el objeto (`cargar_memoria`; sobre el límite duro, `SinMemoria`).
- `Marco` en estado `ObjetoMemoria`: `referencias` = árboles de objetos que lo
  tienen, `dueno` = el objeto que lo creó o se lo apropió, `desplazamiento` =
  su página en ese objeto, banderas del dueño: 0 = está en la lista activa de
  recuperación, 1 = va en las listas de anónimas, 2 = un respaldo la rechazó. Las entradas de las tablas no cuentan referencias: un objeto
  quita sus mapeos (y vacía el TLB) antes de soltar un marco.
- **Copia al escribir sin cadenas de sombra:** `clonar_copia(desplazamiento,
  largo)` reparte los marcos presentes (los dos marcan copiar; los mapeos del
  original pasan a solo lectura). Al escribir: con una sola referencia el
  objeto se apropia del marco; si no, lo copia. Las páginas fijadas o
  bloqueadas se copian al clonar. Un clon solo mira a un padre cuando el
  original es paginado, y ese padre es siempre la raíz paginada: las páginas
  que el clon todavía no tocó siguen al paginador.
- `rango_fisico(desplazamiento, largo)` (la dirección física de un tramo de un
  objeto físico o de su rebanada; lo usa `PantallaCambiar`), `rebanar(desplazamiento, largo)`, `leer`/`escribir` del núcleo (esperan al
  paginador sin cerrojos), `tamano`, `ocupada(desplazamiento, largo)` (lo que ocupan sus páginas, también las guardadas en un respaldo; llamada
  `MemoriaOcupada`, 106; [E-490](../errores/E-490.md)), `redimensionar` (solo anónimas o
  paginadas redimensionables; achicar falla si hay páginas fijadas en lo que
  se quita), `fijar_cache` (solo sin mapeos ni fijaciones; la RAM solo admite
  `Normal`, porque el mapa directo la ve con caché normal), `al_desaparecer`
  (una función que corre una sola vez cuando el objeto desaparece: sin
  manijas, mapeos ni referencias del núcleo; la usa la pantalla, E-014), `operar`
  (`OperacionMemoria`: confirmar, descartar, bloquear/desbloquear, precargar,
  no necesario, vaciar caché con `clflush`, poner a cero; poner a cero páginas
  enteras de una anónima las descarta).
- `fijar(desplazamiento, largo) -> Fijacion` para la pieza de aparatos: suma
  una fijación a cada marco (`Marco::fijar`) y devuelve sus direcciones; las
  páginas fijadas no se recuperan, no se mueven ni se comparten por copia al
  escribir; en una paginada quedan sucias (el aparato puede escribirlas). Se
  sueltan al soltar la `Fijacion` (toma el cerrojo del objeto: desde un hilo).
  `paginas_fisicas(desplazamiento, largo)` solo para físicas y contiguas.
- Página cero global de solo lectura para leer páginas anónimas ausentes; al
  escribir se cambia por una propia y se quitan los mapeos que la veían.
- Derechos por omisión: leer, escribir, ejecutar (anónimas y paginadas; W^X
  se cumple en cada mapeo), mapear, duplicar, transferir, esperar y
  propiedades; las físicas no traen ejecutar y las de solo lectura tampoco
  escribir.

### Espacios (`espacio.rs`)
- `Espacio` (implementa `Objeto`, tipo `Espacio`). `Espacio::nuevo(None)`:
  una zona única `[USUARIO_INICIO, USUARIO_FIN)` con raíz U.
  `Espacio::nuevo(Some((inicio, fin)))`: zona huésped en esas ranuras del
  PML4 (`(0, 0)` = hasta `HUESPED_FIN`) con dos raíces, U (núcleo +
  anfitriona + huésped) y G (núcleo + huésped), que comparten las tablas de
  nivel 3 de la zona huésped (son de G); y una zona anfitriona con el resto,
  con raíz propia R_A (nunca se carga) dueña de sus tablas de nivel 3, que la
  U de cada espacio que la usa apunta (I-011 sección 7).
  `Espacio::nuevo_con_anfitriona(ranuras, &otro)` comparte la zona anfitriona
  de `otro` (`PROCESO_ANFITRION_COMPARTIDO`; mismas ranuras huésped): mismas
  regiones y tablas, y cada cambio vacía el TLB de todos los que la usan.
  La zona cuenta sus espacios sin cerrar (`Zona::usuarios`) y la vacía el último
  que se cierra ([E-241](../errores/E-241.md)). Son de la zona, y por eso comunes a
  todos, la página de tiempo y los futex compartidos.
  `cerrar()` suelta la memoria del espacio aunque queden referencias: quita todas
  las regiones de la zona principal y, si es el último que la usa, de la
  anfitriona. Lo llama `Proceso::finalizar`; si nadie lo hizo, el espacio al
  destruirse. En una zona cerrada mapear da `EstadoIncorrecto` y lo demás
  contesta como sin regiones. Por la manija de un espacio cerrado se sigue
  usando la zona anfitriona mientras otro la use, y `nuevo_con_anfitriona` la
  comparte; con la zona ya cerrada da `EstadoIncorrecto`.
  Las entradas del PML4 de la mitad baja se crean por demanda y no se quitan.
- Regiones en un vector ordenado por dirección con búsqueda binaria (inserción
  con `try_reserve`; un `BTreeMap` no puede fallar al insertar), como mucho
  `MAX_REGIONES` (65536) por zona; `Region` mide 64 bytes para que el vector
  lleno quepa en los 4 MiB contiguos que da el montón
  ([E-238](../errores/E-238.md)). Región: inicio, largo, permisos, máximos (de los
  derechos de la manija de memoria), opciones (`CRECE_ABAJO`), objeto,
  desplazamiento. Sin `FIJA` la dirección se elige al azar
  (`azar::u64_aleatorio`) dejando una página de guarda a cada lado; si 64
  intentos fallan, el primer hueco.
- `mapear(opciones, direccion, &memoria, derechos_memoria, desplazamiento,
  largo) -> dirección` (`FIJA`, `FIJA_REEMPLAZAR`, `CONFIRMAR` que deshace el
  mapeo si no pudo llenarlo, `CRECE_ABAJO`, `ZONA_HUESPED`), `desmapear`,
  `proteger` (dentro de una zona y de los máximos; restringir cambia las
  tablas enseguida, ampliar en el próximo fallo), `operar`, `consultar ->
  InfoRegion`, `leer`/`escribir` de otro espacio (todo o error) y
  `leer_parcial`/`escribir_parcial` (bytes hasta el primer hueco; escribir
  solo donde la manija de memoria tenía escritura), `clave_compartida(dir)`
  (objeto raíz y desplazamiento, para esperas rápidas compartidas),
  `direccion_pagina_tiempo()`, `residentes_entre(a, b)` ([E-478](../errores/E-478.md)), `bytes_residentes()` (una anfitriona compartida
  cuenta solo en el espacio que la creó), `fallos_de_pagina()`,
  `marcar_critico_memoria()`.
- `id_de_zona(dir)` (nunca se repite; clave de las esperas rápidas privadas),
  `registrar_futex_compartido(dir)` (`DireccionInvalida` sin región; hasta
  4096 por zona, `SinRecursos`; se olvida al desmapear) y
  `es_futex_compartido(dir)` (sin candado si la zona no tiene ninguno).
- `tramos_de_programa()` y `esta_libre(a, b)`: dónde puede ir una imagen
  ([programas](programas.md)).
- Permisos: W^X (escribir y ejecutar juntos es `ArgumentoInvalido`, salvo que
  el proceso que llama tenga levantada `W_X`, [nucleo-ancla](nucleo-ancla.md)), ejecutar
  pide el derecho `EJECUTAR` de la manija de memoria, escribir el derecho
  `ESCRIBIR`, y todo mapeo accesible es legible (el hardware no tiene
  escritura ni ejecución sin lectura).
- `CRECE_ABAJO`: un fallo justo debajo de la región la agranda hacia abajo
  usando las páginas anteriores del objeto, mientras quede una página de
  guarda con la región de abajo.
- `activar_en_esta_cpu(huesped)` pone la CPU en la máscara y carga U o G con
  su PCID (cada raíz tiene su identificador, que nunca se reutiliza);
  `desactivar_en_esta_cpu()` carga la maestra si el espacio seguía cargado y
  quita la CPU. Con interrupciones apagadas.
- `memoria_pagina_tiempo()`: memoria física de solo lectura con la página de
  tiempo (la misma para todos), para la segunda salida de `PaginaTiempo`.

### Fallos de página (`fallo.rs`)
- `fallo_de_pagina(&mut MarcoInterrupcion)` sigue el orden de I-009: CR2
  primero; bits reservados → `fallos::fallo_nucleo`; modo núcleo en dirección
  del núcleo (con aviso aparte para la guarda de una pila del núcleo) →
  `fallo_nucleo`; modo núcleo en dirección de usuario solo se resuelve desde
  una rutina de copia con recuperación y en contexto válido (IF en el marco,
  fuera de interrupciones, con proceso), y si no se resuelve sigue en la
  recuperación; sin recuperación → `fallo_nucleo`.
- La resolución corre con interrupciones habilitadas: región, permisos,
  demanda, copia al escribir, paginador (espera interrumpible; si la
  interrumpe un aviso, el acceso se repite después), crecimiento de pilas e
  instalación. Un fallo deja puestas también las páginas de su ventana
  alineada de 16 que ya están en el objeto y no tienen hoja, dentro de la
  misma región y con sus permisos; no crea, trae ni ensucia ninguna, así que lo
  residente y lo cargado al grupo no cambian. No entran las que se están
  guardando en un respaldo ni, donde se puede escribir, las compartidas por
  copia al escribir. Sin memoria: una recuperación directa y otro intento y, si hay
  un respaldo, la espera de «Respaldo de la memoria anónima». Con la
  raíz G cargada la zona anfitriona no existe.
- Fallo de usuario sin resolver: primero un rango de reparo del proceso
  (`avisos::buscar_reparo`, sigue con `rax = -DireccionInvalida`; no en la
  raíz G; vale para cualquier motivo, también al tocar la zona huésped desde el
  anfitrión; una dirección no canónica da #GP y no se repara), si no `avisos::excepcion_de_usuario` con vector 14, el código de
  error, CR2 y `motivo_fallo` (`NO_MAPEADO`, `PERMISO`, `SIN_MEMORIA`,
  `PAGINADOR`). Se cuenta cada fallo en `medicion` (`FallosPagina`) y por
  espacio. Vuelve con las interrupciones apagadas.

### Paginadores (`paginador.rs`)
- `Paginador` (implementa `Objeto`, tipo `Paginador`). `crear_memoria(puerto,
  clave, tamano, opciones)`. Paquetes: `PAGINADOR_LEER` (hasta 16 páginas
  juntas; ver «Lectura en secuencia»), `PAGINADOR_ESCRIBIR` (primera escritura de una página limpia, no
  detiene), `PAGINADOR_SUCIAS` (un paquete por tramo tras `ConsultarSucias`),
  `PAGINADOR_CERRADA` (una vez, cuando no quedan manijas, mapeos ni clones).
- `proveer` mueve páginas desde una memoria anónima (sin copiar si son solo
  de ella) y despierta a los que esperan; `operar`: `Fallar` (las páginas
  pedidas fallan con ese error hasta que se provean o invaliden), `Escrito`,
  `ConsultarSucias`, `Invalidar` (descarta las limpias).
- Lectura en secuencia: un fallo justo donde terminó lo último que se pidió de
  esa memoria pide el doble que la vez anterior, hasta 64 páginas, en paquetes
  de 16; quien espera despierta con el primero. Con presión de memoria no se
  adelanta. Las que nadie tocó llevan la marca `ADELANTADA`: si el paginador
  falla su rango vuelven a estar ausentes en vez de fallidas, y se piden de
  verdad cuando alguien las toca.
- Si una entrega se guarda solo en parte por falta de memoria, las que quedaron
  pedidas vuelven a estar ausentes, para que quien las espera las pida otra vez:
  el paginador recibe un acierto y no las mandaría de nuevo
  ([E-287](../errores/E-287.md)).
- Sucias: limpia (mapeada sin escritura) → al escribir, sucia → consultada,
  en escritura de vuelta y otra vez sin escritura → `Escrito`, limpia; si se
  escribe en medio, vuelve a sucia. La escritura se detecta atrapándola y no
  con el bit D: se avisa enseguida y una página nunca figura limpia mientras
  un mapeo la puede cambiar.
- Al cerrarse el paginador, lo pedido falla con `ParCerrado`. `PaginadorCrear`
  marca al proceso como crítico para la memoria (reserva de emergencia).

### Presión de memoria (`presion.rs`)
- Niveles sobre la memoria libre: presión bajo el 5 % (al menos 1024
  páginas, se sale con 25 % de margen), crítica bajo el 2 % (al menos 256) o
  con la reserva de emergencia en uso. Los grupos registrados reciben
  `PRESION_MEMORIA` y, en crítica, `MEMORIA_CRITICA`; al volver a normal se
  limpian (`PRESION_MEMORIA` sigue en los grupos sobre su límite blando).
- El núcleo nunca elige a quién terminar ([D-029](../decisiones/D-029.md)):
  la pieza de política del usuario decide; ella y los paginadores pueden usar
  la reserva de emergencia.
- Recuperación de páginas limpias de memorias paginadas con listas activa e
  inactiva y segunda oportunidad (bit ACCEDIDA de cada mapeo; sin vaciar el
  TLB, a lo sumo cuesta un fallo de más). La hace un hilo del núcleo
  (`iniciar`) y, una vez, el fallo que se quedó sin memoria.
- Las anónimas tienen sus propias listas activa e inactiva, partidas en 16 por
  dirección física, con la misma segunda oportunidad. Solo se sacan si hay un
  respaldo; sin ninguno se mantienen las listas y nada más cambia.

### Respaldo de la memoria anónima (`respaldo.rs`)
Mecanismo con que las páginas anónimas frías salen hacia un programa que las
guarda y vuelven al tocarlas. Dónde se guardan y con qué política lo decide
ese programa ([D-021](../decisiones/D-021.md)). Investigación:
[I-039](../investigacion/externa/I-039.md). Llamadas 260 a 267
([llamadas](llamadas.md)).
- **`Respaldo`** (implementa `Objeto`, tipo `Respaldo`): `crear(puerto, clave,
  ranuras, prioridad)`, `tomar`, `completar`, `info`, `retirar`. Hasta 32 a la
  vez y 2^30 - 1 ranuras cada uno. Al crearlo se reserva todo lo que hará
  falta para sacar páginas: cuatro bytes por ranura (0,1 % de lo que ofrece) y
  una tabla fija de 4096 *vuelos* (pedidos sin terminar), 3072 para guardar y
  1024 para cargar.
- **Qué sale:** páginas anónimas presentes que nadie usó desde la última
  mirada. No salen: las bloqueadas, las fijadas, las contiguas y físicas, las
  pilas sombra, ni la memoria que creó o tiene mapeada un proceso excluido. Un
  proceso crítico para la memoria (atiende un paginador o un respaldo) está
  siempre excluido; lo que se le estaba guardando al quedar excluido no llega a
  salir. Una página que dos memorias comparten por copia al
  escribir se queda mientras la compartan.
- **Guardar:** la entrada pasa a guardándose, la página sale de todas las
  tablas con el TLB vaciado y se publica `GUARDAR`. El marco se libera solo
  cuando el programa completa bien; si falla, la página sigue en uso y vuelve
  a las listas. Tocarla mientras tanto la recupera en el acto y el guardado se
  descarta. Tras 64 fallos seguidos el respaldo descansa de 100 ms a 10 s; un
  acierto lo reinicia. Con varios respaldos se usa el de mayor prioridad con
  lugar; una página que ese rechazó se ofrece al de menor prioridad.
- **Traer:** un fallo, una lectura o escritura del núcleo o de otro proceso,
  fijar, bloquear, confirmar o proveer a un paginador piden `CARGAR` (con sus
  vecinas, si hay memoria de sobra) y esperan sin cerrojos; todos los que
  esperan la misma página se despiertan juntos. La espera la corta un aviso si
  el acceso fue del programa (se repite solo), y solo la terminación si fue del
  núcleo a mitad de una llamada. Una carga fallida deja la página fallida, con
  el mismo error que un paginador. Descartar, achicar, poner a cero o escribir
  la página entera la sueltan sin traerla. Un clon comparte la ranura.
- **Ranuras:** cada una cuenta las entradas que la apuntan y el vuelo que la
  usa. Al quedar sin ninguna se entrega `SOLTAR`, y solo después se reparte de
  nuevo. Un programa con varios hilos tiene que atender los `SOLTAR` antes de
  tomar más pedidos. Orden de entrega: cargas, `SOLTAR`, guardados.
- **Falta de memoria:** el marco de una carga se reserva al pedirla, así el
  programa nunca recibe una página sin lugar. Quien se queda sin memoria (del
  sistema o del límite duro de un grupo) saca páginas frías, de ese grupo si el
  límite es suyo, y espera (`Paciencia`) mientras algún guardado avance: 10 s
  sin avance, 2 s si no hay nada que sacar, 60 s en total. Después falla como
  sin respaldo. Un proceso excluido espera 500 ms sin avance y después usa la
  reserva de emergencia; uno crítico la usa enseguida. Durante una pausa los
  demás siguen intentando (hasta 600 intentos de 100 ms): nada sale, pero la
  pausa termina.
- **Equilibrio** (hilo de `presion.rs`): bajo `empezar_milesimas` de memoria
  libre saca hasta `parar_milesimas`, contando lo que ya se está guardando, y
  reparte entre anónimas y limpias de paginadas según `preferencia_anonimas`.
- **Expulsar** (`RespaldoExpulsar`) da dos vueltas: la primera limpia la marca
  de uso y saca lo que ya estaba frío, la segunda saca lo que nadie tocó. No
  espera: si la tabla se llena, devuelve lo que entró.
- **Retirar:** el hilo «respaldo» pide todo de vuelta (aunque pase el límite de
  su grupo: es memoria que ya tenía) y activa `SENALADO` al terminar. Si no
  cabe, lo dice en el registro cada 10 s y sigue intentando.
- **Muerte del programa** (o cierre de la última manija): lo que se guardaba
  vuelve a usarse, lo guardado queda fallido con `ParCerrado`, los que
  esperaban se despiertan y el registro dice cuántas páginas eran y de qué
  procesos.
- **Cuentas:** lo guardado deja de contar como memoria del grupo y se suma en
  `Grupo::memoria_guardada`; una página pedida ya cuenta como residente.
- **Pausa** (`pausar`, `traer_ahora`, `reanudar`): la usan la suspensión y la
  hibernación ([energia](energia.md), [hibernacion](hibernacion.md)). En pausa
  no se guarda ni se suelta ninguna ranura; las cargas siguen.
- **Límites conocidos:** un vaciado de TLB por página que sale; expulsar por
  proceso solo ve la memoria que tiene mapeada; al traer una página que un clon
  comparte, cada uno recibe su propia copia. El núcleo no puede impedir que un
  programa del que depende el respaldo (el que lo atiende o el del disco) espere
  una página guardada de otro, al fijar, mapear y tocar o copiar una memoria
  ajena: ese hilo queda esperando, así que los pedidos del respaldo los tiene que
  poder atender otro.

### Orden de candados de la segunda mitad
`Zona::regiones` (cerrojo) → cerrojo del objeto (un clon antes que su raíz
paginada) → registro de objetos con páginas guardadas (`respaldo`) →
`Zona::tablas` (la anfitriona antes que la principal) → candados giratorios
(central del respaldo y, dentro de él, su puerto; listas de recuperación,
grupos, memoria física). Con la central tomada no se suelta ninguna referencia
a un objeto. El vaciado de TLB se hace con cerrojos tomados y ningún candado.
Un fallo copia lo que necesita de la región, suelta el cerrojo de regiones y
solo instala si la secuencia de la zona no cambió; quien quita o restringe
regiones sube la secuencia y limpia las tablas antes de cambiar los registros
de mapeo de los objetos. Soltar una zona o un objeto no toma cerrojos de
otros objetos vivos.

`Zona::futex_compartidos` es giratorio y se toma con el cerrojo de regiones
puesto, nunca al revés.

### Clonar muchas veces
Un clon de copia al escribir no cuelga del objeto de que salió: los dos tienen
los mismos marcos con `COPIAR` y una referencia más, así que clonar en cadena no
alarga nada ni hace más caro un fallo. Solo un clon de memoria paginada
conserva un padre, siempre la raíz. Quien clona paga cada página que comparte.
Quitar entradas de un objeto con muchos mapeos mira primero el rango de cada
uno (`actuar_en_mapeos`).

Desmapear un rango que nunca se tocó no vacía ningún TLB: el procesador no
guarda entradas no presentes, y quien quitó una presente ya lo vació.

### Cuidados de la segunda mitad
- Nunca se copia memoria de usuario ni se espera al paginador o a un respaldo con un cerrojo
  de memoria tomado: un fallo dentro de la copia tomaría el mismo cerrojo.
- Toda reserva que pide un programa puede fallar (`try_reserve`, árbol de
  páginas, regiones); las operaciones largas llaman a
  `tareas::planificador::punto_de_preferencia()`.
- Un marco en las listas de recuperación tiene como `dueno` un objeto vivo que
  lo tiene (todo marco con una sola referencia y sin `COPIAR` ya fue adoptado,
  también los que se copian al clonar); el objeto lo saca de las listas antes de
  soltarlo, y la recuperación lee el dueño con el candado de las listas tomado.
- Un espacio se destruye sin ninguna CPU en su máscara. `Espacio::cerrar` sí
  corre con el espacio cargado en alguna CPU (la del hilo que muere, las
  ociosas): sube la secuencia, limpia las tablas de sus tramos con su vaciado de
  TLB y después suelta las regiones; las raíces y sus tablas de nivel 3 quedan
  hasta que se destruye. Toma cerrojos: desde un hilo, con interrupciones y sin
  candados. Escrito el 2026-12-23, sin probar en la máquina real.
- Lo que está a medias cuando se cierra (una copia de `ProcesoLeerMemoria`, un
  fallo, un guardado en un respaldo) sostiene el objeto de memoria, no la región:
  termina bien y la memoria se libera con su referencia.

### Pruebas de la segunda mitad
Sin comprobaciones automáticas ([D-038](../decisiones/D-038.md)). En la
máquina de César: los fallos por CPU y por proceso en las mediciones; un
programa que mapea, escribe, clona con copia al escribir, desmapea y compara
`memoria::estadisticas()` antes y después (todo vuelve a su valor); cada
invariante rota (árbol sin vaciar, marco liberado en una lista, espacio
cargado al destruirse) se detiene con su estado completo. La sección «modo
huésped» de `inicio` clona en cadena 5000 veces, hace 300 procesos hijos con su
copia, clona con cuatro escritores a la vez en tres procesos y pone 40000
regiones en un espacio.

## Lo que falta
Los nodos están escritos el 2026-12-25, sin compilar ni probar.
- Mover las páginas que ya existen al cambiar la política o al mudarse el hilo.
- Presión y recuperación por nodo: `Atar` no recupera memoria antes de fallar.
- Memoria que aparece o se va con la máquina en marcha.
- El nodo de cada aparato (`_PXM`) para la memoria de sus DMA.
