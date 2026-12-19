---
id: memoria
tipo: declaracion
capa: base
codigo: nucleo/src/memoria/
depende_de: [nucleo, comun, cpu, sinc, registro]
decisiones: [D-029, D-035, D-045]
errores: []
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
---

# memoria

Memoria del núcleo. Esta hoja cubre la primera mitad, escrita el 2026-12-19:
memoria física, tablas de páginas, PCID, TLB, montón, zona virtual del núcleo
y protección de la imagen. La segunda mitad (objetos de memoria, espacios,
fallos de página de usuario, copia al escribir, paginadores y presión) se
agrega sobre esta base; lo que necesita está en la última sección.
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
   uso (ELF del núcleo, programas del paquete) y luego
   `liberar_datos_arranque()`, que libera `Recuperable` y `DatosArranque` y
   quita de la maestra la mitad baja heredada del cargador. Después no se lee
   más `InfoArranque`. `liberar_rango_retenido` devuelve lo retenido;
   `liberar_acpi_recuperable()` libera `AcpiRecuperable` cuando `acpi` termina.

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
- Nunca se entregan la página 0 ni nada bajo 1 MiB. Liberar no pone a cero.
- API: `reservar(orden, Zona)`, `reservar_pagina()`, `reservar_pagina_cero()`,
  `reservar_pagina_emergencia()`, `reservar_contiguas(paginas, Zona,
  alineacion)` (DMA; por encima de 4 MiB recorre los metadatos con la zona
  tomada), `liberar(dir, orden)`, `liberar_pagina(dir)`,
  `liberar_contiguas(dir, paginas)`, `cambiar_estado(dir, paginas, estado)`,
  `marco(dir) -> Option<&'static Marco>`, `drenar_listas_cpu()`,
  `memoria_total()`, `memoria_libre()`, `estadisticas()`.
- `ListaMarcos`: lista doble de marcos sin memoria propia, con los enlaces del
  `Marco`; la usan el asignador, el montón y la usa la segunda mitad.

### Tablas de páginas (`paginas.rs`)
- `TablaPaginas`: `TablaPaginas::nucleo(|maestra| ...)` (la maestra con su
  candado), `nueva_usuario()`, `raiz()`, `mapear`, `mapear_grande` (2 MiB y
  1 GiB), `desmapear -> Option<(DirFisica, entrada)>`, `traducir`,
  `proteger`, `entrada_mut` (bits accedida y sucia, y estados propios en
  entradas no presentes), `dividir`, `recorrer`, `liberar_tablas_vacias`
  (con un `LoteTlb`) y `destruir` (también al soltarla).
- La maestra es una copia propia de las tablas del cargador con las 256
  entradas de la mitad alta siempre presentes; cada tabla de usuario las copia
  al nacer. Una tabla de usuario no puede tocar la mitad alta.
- Toda hoja de la mitad alta es GLOBAL; en la mitad alta no hay W+X. Las
  tablas intermedias de usuario llevan usuario+escritura; el control va en la hoja.
- `Permisos` (`LEER` implícito, `ESCRIBIR`, `EJECUTAR`, `USUARIO`, `GLOBAL`);
  `comun::llamadas::Cache` se traduce a PWT/PCD/PAT según `comun::arranque::pat`.
- `TablaPaginas` no es `Sync`: la protege su dueño.

### PCID (`pcid.rs`) y TLB (`tlb.rs`)
- PCID por CPU con generaciones: cada CPU entrega PCID nuevos en orden; uno
  nuevo se carga sin vaciar; al agotarse los 4095 sube la generación y vacía
  una vez. 16 ranuras por CPU recuerdan espacios recientes.
  `cargar_espacio(raiz, id_espacio) -> bool` (si hubo vaciado),
  `espacio_actual()`, `activo()`. `ID_NUCLEO = 0` es la maestra.
- `vaciar_local`, `vaciar_espacio(mascara, raiz, id, inicio, fin)` con una IPI
  agrupada a las CPU que tienen el espacio e invalidación diferida (ranura
  vieja) en las demás; `vaciar_nucleo(inicio, fin)` a todas; más de 32
  páginas vacía todo. `LoteTlb` junta rangos y marcos y libera los marcos
  solo tras la confirmación de todas las CPU.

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

### Protección (`proteccion.rs`)
Al iniciar: imagen con texto R+X, solo lectura R y datos RW sin ejecución
(partiendo hojas grandes si hace falta), mapa directo sin ejecución, ninguna
hoja W+X en la mitad alta, GLOBAL en toda la mitad alta y CR0.WP encendido.
Corrige y cuenta cada corrección; la zona UEFI solo se informa.

## Se toca libremente
Los cuerpos de las funciones mientras cumplan esta hoja y los contratos de
`nucleo`; las constantes de ajuste (`LOTE_CPU`, `MAXIMO_CPU`,
`RESERVA_EMERGENCIA`, `CAPACIDAD`, `LOTE`, `MAX_VACIAS`, `UMBRAL_PAGINAS`,
`RANURAS`) según lo que digan las mediciones.

## No tocar sin revisar
- `Marco` (`fisica.rs`): 32 bytes y el uso de cada campo por estado; el
  asignador, el montón y la segunda mitad dependen de esa forma.
- `LoteTlb` (`tlb.rs`): ningún marco vuelve al asignador antes de que todas
  las CPU confirmaron el vaciado.
- `paginas::iniciar`: la maestra tiene las 256 entradas de la mitad alta y
  nunca cambian; si faltara una, un mapeo del núcleo no se vería en todos los
  espacios.

## Dónde tener más cuidado
- **Orden de candados:** rangos de la zona del núcleo → tabla maestra (o tabla
  del espacio) → cargadores del montón de la CPU → clase del montón → lista de
  marcos de la CPU → zona física. La reserva de emergencia, el estado de PCID
  de cada CPU y el candado del arranque son hojas (el del arranque toma zonas
  adentro).
- **Nunca se espera una IPI con un `Candado` tomado** (apaga interrupciones y
  otra CPU puede estar girando por él sin atender la IPI): se suelta el
  candado y después se ejecuta el `LoteTlb`.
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

## Lo que agrega la segunda mitad
- **Objetos de memoria** (estilo VMO, I-009 sección 6): páginas en estado
  `ObjetoMemoria` con `dueno` = puntero opaco al objeto y `desplazamiento` =
  página dentro del objeto (por eso un objeto tiene a lo sumo 2^32 páginas).
  `referencias` cuenta referencias o mapeos y `fijaciones` las fijaciones para
  DMA (`Marco::fijar`/`soltar_fijacion`; liberar un marco fijado se detiene).
  Las banderas 0..14 son del dueño (sucia, accedida, esperando al paginador,
  copia al escribir). Los enlaces del `Marco` sirven para sus listas de
  recuperación con `ListaMarcos`; un marco está en una sola lista a la vez y
  debe salir de ella antes de `LoteTlb::liberar_despues`.
- **Espacios:** cada `Espacio` es dueño de una `TablaPaginas::nueva_usuario()`
  detrás de su candado (durmiente, o se suelta antes de vaciar el TLB), lleva
  una `MascaraCpus` de las CPU que lo tienen cargado y un `id_espacio` único.
  Al cambiar de proceso, `tareas` pone la CPU en la máscara, llama a
  `pcid::cargar_espacio` y quita la CPU de la máscara del espacio anterior.
  Para quitar o restringir mapeos usa `LoteTlb` con
  `ejecutar_espacio(mascara, raiz, id)`; al destruir el espacio, después de
  sacarlo de todas las CPU, `TablaPaginas::destruir`.
- **Fallos de página de usuario:** `entrada_mut` y `traducir` para resolver;
  `mapear` para instalar; una entrada nueva no necesita vaciar el TLB.
  `es_guarda_de_pila` para informar desbordes del núcleo.
- **Copia al escribir y clonar un espacio:** `recorrer` sobre la mitad baja,
  `proteger` para pasar a solo lectura y un `LoteTlb` por espacio.
- **Recuperación y presión:** `EntradaHoja::limpiar_accedida`/`limpiar_sucia`
  y `recorrer` para envejecer páginas; `fisica::estadisticas()` y
  `memoria::estadisticas()` para los niveles; `reservar_pagina_emergencia`
  para el manejador de falta de memoria y los paginadores.
- **Puntos de preferencia:** cuando exista `tareas`, las operaciones largas de
  la segunda mitad (recorrer o destruir espacios grandes, poner a cero mucha
  memoria) llaman a `tareas::planificador::punto_de_preferencia()`.
