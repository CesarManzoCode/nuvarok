---
id: cargador-dinamico
tipo: declaracion
capa: pieza
codigo: usuario/cargador-dinamico
depende_de: [comun, biblioteca, nucleo, programas, tareas]
decisiones: [D-011, D-021, D-029, D-030, D-031, D-035, D-045]
errores: []
zonas_protegidas:
  - ruta: usuario/cargador-dinamico/src/tls.rs#Tabla::calcular
    huella: ""
    motivo: "Ubica los bloques de TLS bajo el puntero de hilo. El primero tiene que caer donde el enlazador ya escribió el código local-exec del programa (tp - redondear(tamaño, alineación)); otra cuenta hace que el programa lea y escriba memoria ajena sin que nada falle."
  - ruta: usuario/cargador-dinamico/src/main.rs#cargar
    huella: ""
    motivo: "Desde que fija la base de FS del programa no puede reservar memoria ni tomar candados de la biblioteca del cargador (su bloque de hilo ya no es el del cargador); el orden de los pasos (reubicar, diferidas, RELRO, mensaje, TLS, iniciadores, salto) es el contrato con el programa."
  - ruta: comun/src/llamadas.rs#EntornoDinamico
    huella: ""
    motivo: "Forma del entorno que el cargador pasa en rdx y que lee la biblioteca del programa (usuario/biblioteca/src/dinamico.rs); un cambio de un solo lado deja a todo programa dinámico sin arrancar."
---

# cargador-dinamico

Cargador dinámico de modo usuario: el intérprete (`PT_INTERP`) de los
programas ELF de x86-64 enlazados con bibliotecas compartidas, y el
lanzador con que un programa arranca otro. Escrito el 2026-12-19 en Rust
([D-029](../decisiones/D-029.md)), sin copiar código de Linux, glibc ni musl
([D-011](../decisiones/D-011.md)), con principios generales de los
cargadores grandes ([D-045](../decisiones/D-045.md), [I-019](../investigacion/externa/I-019.md)).
Es una pieza general ([D-030](../decisiones/D-030.md)): no sabe nada de
Linux ni de ninguna personalidad ([D-021](../decisiones/D-021.md),
[D-031](../decisiones/D-031.md)); solo entiende ELF y la interfaz de
Nuvarok. El núcleo no carga bibliotecas: solo carga static-pie, y con eso
carga a este cargador (`ProcesoCargar`).

## Qué hace y qué promete

### Partes
| Parte | Qué es |
|---|---|
| `src/elf_dinamico.rs` (biblioteca `cargador_dinamico`) | Lectura y validación de un ELF con sección dinámica: segmentos, `PT_INTERP`, `PT_TLS`, `PT_GNU_RELRO`, `DT_*`, tablas de símbolos y de dispersión (`DT_HASH`, `DT_GNU_HASH`), reubicaciones (`DT_RELA`, `DT_JMPREL`, `DT_RELR`). |
| `src/lanzar.rs` (biblioteca `cargador_dinamico`) | `lanzar`: arranca un programa, estático o dinámico, en un proceso nuevo. |
| `src/main.rs`, `carga.rs`, `tls.rs`, `enlace.rs` (ejecutable `cargador-dinamico.elf`) | El cargador que corre dentro del proceso del programa. |

### Lanzar un programa (`lanzar::lanzar`)
`lanzar(grupo, nombre, ejecutable, archivos, extras) -> Result<Lanzado, Fallo>`
sigue el modelo de crear el proceso vacío y llenarlo desde afuera:
1. `ProcesoCrear` en `grupo` y `HiloCrear` del hilo `principal`.
2. Lee el ejecutable de `archivos`. Sin `PT_INTERP` (static-pie), le pide al
   núcleo que lo cargue a él; con `PT_INTERP`, le pide que cargue el
   archivo de `archivos` con ese nombre (`ProcesoCargar`).
3. Arma el `MensajeInicial` (versión `VERSION_INTERFAZ`, página de tiempo y
   base que devolvió `ProcesoCargar`) con, en este orden: `PROCESO_PROPIO`,
   `HILO_PROPIO` (duplicados), `ESPACIO_PROPIO`; si es dinámico, el
   ejecutable con `papel::EJECUTABLE` y cada otro archivo con
   `papel::BIBLIOTECA` (duplicados con `LEER | DUPLICAR | TRANSFERIR |
   LEER_PROPIEDADES`: nunca escribibles); y las `extras` movidas, en su
   orden.
4. Escribe el mensaje en un canal, le da el otro extremo al hijo
   (`ProcesoDarManija`) y arranca (`ProcesoIniciar(entrada, tope de pila,
   canal, base)`).
5. Si algo falla después de crear el proceso, lo termina. `Fallo` dice el
   paso, el error del núcleo y el detalle.

### Dentro del proceso (`cargador-dinamico.elf`)
Es un static-pie hecho con la biblioteca de Nuvarok. Lee su mensaje inicial
y:
1. **Descubre** (`carga::descubrir`): lee el programa (`EJECUTABLE`) y, a lo
   ancho, cada `DT_NEEDED`, buscándolo por `DT_SONAME` o por nombre de
   archivo entre las `BIBLIOTECA` recibidas. Cada módulo se carga una vez.
   Una dependencia que falta es un error que la nombra.
2. **Valida** (`Imagen::leer`), antes de mapear nada: x86-64, little endian,
   `ET_DYN` o `ET_EXEC`; ningún segmento escribible y ejecutable a la vez;
   segmentos en orden, sin compartir página con permisos distintos; a lo más
   un `PT_DYNAMIC`, un `PT_TLS` y un `PT_GNU_RELRO`; rechaza `DT_TEXTREL`,
   `DF_TEXTREL`, `DT_REL` (x86-64 usa RELA), tamaños de entrada distintos de
   los de x86-64 y `DT_PLTREL` que no sea RELA. Las tablas se ubican en el
   archivo por los `PT_LOAD`.
3. **Mapea** (`carga::mapear`): la base de cada imagen independiente la
   elige el núcleo al azar (reserva sin `FIJA` que se suelta y se ocupa con
   `FIJA`); cada segmento es un objeto de memoria anónimo propio con el
   contenido del archivo y el resto en cero, mapeado con sus permisos y con
   una manija cuyos derechos son esos permisos como máximo: el texto no se
   puede volver escribible.
4. **TLS** (`tls`): variante II. Los bloques de todos los módulos son
   estáticos (todos se cargan al arrancar): el del programa primero, en
   `tp - redondear(tamaño, alineación)`, y cada uno debajo del anterior con
   la misma congruencia que en el archivo. Números de módulo desde 1. El
   puntero de hilo queda alineado a lo más grande entre 64 y las
   alineaciones de los bloques.
5. **Enlaza** (`enlace`), de la última biblioteca al programa. Búsqueda de
   símbolos por `DT_GNU_HASH` (con filtro de Bloom) o `DT_HASH`, en el orden
   programa, bibliotecas en orden de carga, y los propios del cargador
   (`__tls_get_addr`). Los locales, los `STV_PROTECTED` y los de módulos con
   `DT_SYMBOLIC` se resuelven primero en su módulo. Un débil sin definir vale
   0. Tipos: `NONE`, `RELATIVE`, `64`, `GLOB_DAT`, `JUMP_SLOT` (todo se
   enlaza al cargar), `32`, `32S` (con comprobación de rango), `COPY`
   (tamaños iguales), `IRELATIVE`, `DTPMOD64`, `DTPOFF64`, `TPOFF64`,
   `TPOFF32`, y las relativas compactas de `DT_RELR`. Todo destino se
   comprueba dentro de un segmento escribible del módulo. Las que llaman a
   un resolvedor (`IRELATIVE` y las que apuntan a un `STT_GNU_IFUNC`) se
   difieren hasta que todo lo demás está escrito. Los problemas se juntan
   (hasta 32) y se muestran todos juntos; si hubo alguno no se corre
   ningún resolvedor.
6. **RELRO**: las páginas enteras de `PT_GNU_RELRO` quedan de solo lectura
   (`EspacioProteger`).
7. **Iniciadores y finalizadores**: orden de iniciación por recorrido en
   profundidad desde el programa (cada módulo después de sus
   dependencias; un ciclo se corta donde se cierra): `DT_PREINIT_ARRAY` del
   programa, y por módulo `DT_INIT` y después `DT_INIT_ARRAY`. Los
   finalizadores van al revés: por módulo, en orden inverso de iniciación,
   `DT_FINI_ARRAY` de atrás para adelante y después `DT_FINI`. 0 y -1 en un
   arreglo se saltan. Las funciones se llaman sin argumentos.
8. **Mensaje del programa**: un `MensajeInicial` nuevo con todas las manijas
   recibidas en el orden del núcleo, más el programa y las bibliotecas
   (para que el programa pueda pasarlas), y las de papel desconocido al
   final. La base del mensaje es la del programa.
9. **Hilo principal**: mapea el TLS más `RESERVA_BLOQUE_HILO` (512 bytes)
   en cero, copia las imágenes iniciales (`EntornoDinamico::tls_iniciar`) y
   fija `BASE_FS`. Desde ahí no reserva memoria ni toma candados.
10. Corre los iniciadores y salta a la entrada del programa con `rdi` =
    canal, `rsi` = base, `rdx` = `&EntornoDinamico`.

`EntornoDinamico` (`comun::llamadas`, versión 1) da al programa
`finalizar` (corre los finalizadores una sola vez), `tls_tamano`,
`tls_alineacion`, `tls_iniciar(tp)` y `tp_principal`. La biblioteca de
Nuvarok lo usa para su bloque de hilo, para el TLS de cada hilo nuevo y para
llamar a `finalizar` después de `principal` (ver `biblioteca`).

### Fallos
Si algo falla, el cargador escribe en la consola `cargador dinámico:` y el
detalle completo (archivo, reubicación, símbolo, segmento, llamada y error)
y termina con el error como código negativo
([D-035](../decisiones/D-035.md)). Un pánico del cargador sale por el pánico
de la biblioteca.

### Lo que no hace
No hay `dlopen` ni carga perezosa: todo se carga y se enlaza al arrancar
(`BIND_NOW` siempre). No hay versiones de símbolos (`DT_VERSYM`), rutas de
búsqueda ni variables de entorno: las bibliotecas son las que el lanzador le
entrega. No hay TLS dinámico (módulos cargados después). Los iniciadores no
reciben `argc`, `argv` ni el entorno, porque Nuvarok no los tiene; quien los
quiera los pone la personalidad.

## Se toca libremente
Textos de los fallos, `MAX_PROBLEMAS`, la forma de ordenar internamente y los
cuerpos de las funciones mientras se cumpla esta hoja.

## No tocar sin revisar
- `tls.rs#Tabla::calcular`: la ubicación del primer bloque la fija el
  enlazador en el código del programa; la de los demás la usan las
  reubicaciones `TPOFF*` de las bibliotecas.
- `main.rs#cargar`: desde que fija la base de FS, el bloque de hilo es el
  del programa; cualquier reserva de memoria o candado de la biblioteca del
  cargador usaría un bloque ajeno.
- `comun/src/llamadas.rs#EntornoDinamico`: contrato con la biblioteca del
  programa.

## Dónde tener más cuidado
- **El cargador y el programa tienen cada uno su biblioteca de Nuvarok** (su
  asignador, sus candados): no comparten nada salvo `EntornoDinamico`.
  `finalizar`, `tls_iniciar` y `__tls_get_addr` corren con el bloque de hilo
  del programa y solo leen tablas escritas antes de arrancarlo.
- **El cargador necesita el espacio propio** para mapear; si el mensaje no
  lo trae, usa una copia del que tiene su asignador.
- **Las memorias del paquete de arranque vienen en páginas enteras**
  rellenas con ceros: todo largo se toma del ELF, nunca del tamaño de la
  memoria.
- **El núcleo carga a este cargador con `ProcesoCargar`** y le aplica las
  reglas de `inicio` (static-pie, solo `R_X86_64_RELATIVE`, W^X): el
  cargador no puede tener TLS propio ni bibliotecas.
- **Los programas de Nuvarok se enlazan con
  `--dynamic-linker=cargador-dinamico.elf`**: el lanzador busca el
  intérprete por ese nombre entre los archivos que recibe.

## Pruebas
Las comprobaciones automáticas vienen apagadas
([D-038](../decisiones/D-038.md)). En la máquina de César, arrancando desde
USB, la sección «cargador dinámico» de `inicio` (ver `inicio` y
`prueba-dinamica`):
- `ProcesoCargar` carga el cargador en un proceso vacío y rechaza un
  programa con intérprete; `ProcesoDarManija` mueve un extremo de canal y
  rechaza una manija sin `TRANSFERIR`.
- `prueba-dinamica.elf` arranca con `lanzar` y comprueba desde adentro cada
  tipo de enlace, el TLS (también en un hilo nuevo), RELRO, W^X, el orden de
  iniciadores y el de finalizadores.
