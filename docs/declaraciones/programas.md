---
id: programas
tipo: declaracion
capa: base
codigo: nucleo/src/programas/
depende_de: [nucleo, comun, memoria, tareas, objetos, registro, azar]
decisiones: [D-029, D-035, D-045]
errores: []
zonas_protegidas:
  - ruta: nucleo/src/programas/mensaje.rs#bytes
    huella: ""
    motivo: "Arma byte a byte el MensajeInicial y los ManijaInicial que lee la biblioteca de usuario; su forma la fija comun/src/llamadas.rs y un cambio de un solo lado deja a inicio sin arrancar."
  - ruta: nucleo/src/programas/imagen.rs#validar
    huella: ""
    motivo: "Decide qué ELF entra a modo usuario: W^X por segmento, solo R_X86_64_RELATIVE dentro de los segmentos, sin intérprete ni bibliotecas dinámicas. Aflojar una regla deja cargar imágenes que el núcleo no sabe dejar bien."
---

# programas

Carga del primer programa (`inicio`) desde el paquete de arranque, escrita el
2026-12-19. Sigue la convención «Arranque de hilos y programas» de
`comun/src/llamadas.rs`. Escrita en Rust sin dependencias
([D-029](../decisiones/D-029.md)), con principios generales de los cargadores
de los grandes (validar todo antes de crear nada, reubicar desde el cargador,
RELRO de solo lectura, base aleatoria) y sin copiar código
([D-045](../decisiones/D-045.md)).

## Qué hace y qué promete

### Interfaz (`crate::programas`)

| Elemento | Qué hace |
|---|---|
| `iniciar(&InfoArranque) -> Result<(), Error>` | Carga `inicio.elf` y arranca su hilo principal. Una sola vez: la segunda llamada devuelve `EstadoIncorrecto`. |
| `NOMBRE_INICIO` | `"inicio.elf"`, el nombre que el cargador da al primer archivo del paquete. |
| `cargar(datos, nombre, grupo) -> Result<Cargado, Error>` | Carga otro programa para `ProcesoCargar`: valida, crea proceso y espacio en `grupo` y arma la imagen (ver «Otros programas»). |
| `MAX_ELF_CARGA` | 64 MiB: el ELF más grande que acepta `ProcesoCargar`. |

### Orden en el arranque (lo hace el integrador)
1. Después de `tareas::iniciar()` y de `tareas::iniciar_cpu()` en la CPU de
   arranque: crea un proceso y un hilo y pone el hilo en la cola de esa CPU.
   Con el reloj (página de tiempo), el registro y el azar ya iniciados.
2. Antes de `memoria::liberar_datos_arranque()`: lee `InfoArranque` y el
   paquete, que viven en memoria `DatosArranque`.
3. Antes de `tareas::comenzar()`: el hilo de `inicio` corre en cuanto alguna
   CPU planifica.
4. Si devuelve error, el integrador lo muestra con la pantalla de fallo
   ([D-035](../decisiones/D-035.md)); el detalle ya está en el registro.

### Memoria del paquete de arranque
- Cada archivo del paquete ocupa páginas físicas propias y contiguas desde
  `Programa.fisica`, `max(1, ⌈tamano / 4096⌉)` páginas, en una región
  `DatosArranque`.
- `iniciar` retiene esos rangos exactos con `memoria::retener_rango` antes de
  leerlos. Si el integrador ya los había retenido, retenerlos otra vez no
  cambia nada; si ya no son memoria del arranque (se llamó después de
  `liberar_datos_arranque`), falla con `EstadoIncorrecto` sin leerlos.
- Todo lo que hace falta después se copia en objetos de memoria anónimos;
  ninguna página del paquete pasa a un objeto. Al terminar, haya salido bien o
  no, `iniciar` devuelve todos los rangos con `memoria::liberar_rango_retenido`
  y registra los KiB devueltos. El integrador no retiene ni libera nada del
  paquete por esta pieza, y no debe liberarlo otra vez.

### Validación (`imagen.rs`), todo antes de crear nada
- `comun::elf::Elf::leer` sin errores; `ET_DYN` (static-pie); la imagen empieza
  en la dirección 0 y mide a lo sumo 1 GiB.
- Sin `PT_INTERP`, sin `DT_NEEDED`; un solo `PT_DYNAMIC` y un solo `PT_GNU_RELRO`.
- Cada `PT_LOAD` con contenido: no es escribible y ejecutable a la vez (W^X);
  alineación potencia de 2 entre 4 KiB y 1 GiB, dirección y desplazamiento
  congruentes con ella; en orden y sin compartir páginas con el anterior.
- La entrada cae dentro de un segmento ejecutable.
- Reubicaciones: de las tablas `DT_RELA` y `DT_JMPREL` de `PT_DYNAMIC` (como un
  cargador en ejecución) o, sin `PT_DYNAMIC`, de las secciones `SHT_RELA`
  cargables. Cada una es `R_X86_64_RELATIVE` sin símbolo y sus 8 bytes caen
  dentro de un segmento. `DT_REL` y `DT_RELR` se rechazan en vez de ignorarse.
- Cada rechazo queda en el registro con el archivo, la cabecera o la
  reubicación y el motivo, y se devuelve `FormatoInvalido`.

### Carga (`carga.rs`)
- Proceso `inicio` (nombre del archivo sin `.elf`) en el grupo raíz con
  `Proceso::nuevo` y un `Espacio::nuevo(None)`.
- Base aleatoria uniforme (`azar`, con descarte para no favorecer posiciones)
  entre todas las que dejan la imagen entera en `[USUARIO_INICIO,
  USUARIO_FIN)` con una página libre a cada lado, múltiplo de la mayor
  alineación de los segmentos.
- Un `ObjetoMemoria` anónimo por segmento, del tamaño del segmento en páginas,
  con el contenido del archivo copiado con `ObjetoMemoria::escribir`; el bss
  queda en cero por demanda. Las reubicaciones se escriben desde el núcleo
  (valor = base + sumando) antes de mapear nada.
- Cada segmento se mapea con `mapeo::FIJA` y sus permisos; los derechos con que
  se mapea son sus máximos, así que el programa no puede volver escribible su
  texto. Las páginas enteras de `PT_GNU_RELRO` dentro de un segmento escribible
  se mapean de solo lectura, también como máximo.
- Pila: memoria anónima de 1 MiB mapeada entera, lectura y escritura, en una
  dirección al azar que elige `Espacio::mapear` con una página de guarda sin
  mapear a cada lado. Lleva `CRECE_ABAJO`; como cubre el objeto desde el
  desplazamiento 0, no crece: la marca de pila queda para `EspacioConsultar`.
- Página de tiempo con `Espacio::direccion_pagina_tiempo()`; su dirección va
  en `MensajeInicial.pagina_tiempo`.
- Símbolos: copia del ELF completo en una memoria anónima, registrada en
  `Proceso::simbolos()` con `SimbolosPrograma { desplazamiento: 0, largo:
  tamaño del archivo, base }` para que `fallos` simbolice.
- Hilo `principal` con `Hilo::nuevo`.
- Canal inicial con `Canal::crear_par`: el extremo del programa entra en su
  tabla de manijas con sus derechos por defecto; el del núcleo escribe el
  mensaje con `Canal::escribir_nucleo` y se suelta (el programa ve
  `PAR_CERRADO` después de leerlo).
- Si algo falla después de crear el proceso, se termina con código
  `-(error)` (nunca corrió) y se devuelve el error.

La parte común (segmentos, reubicaciones, mapeos, pila, página de tiempo,
símbolos e hilo `principal`) está en `carga.rs#armar_imagen` y la usan
`inicio` y `ProcesoCargar`; el canal y el mensaje inicial son solo de
`inicio`.

### Otros programas (`ProcesoCargar`)
`programas::cargar` hace con un ELF que le da un programa lo mismo que con
`inicio.elf`: misma validación (todo antes de crear nada), base al azar,
segmentos, reubicaciones, pila, página de tiempo, símbolos e hilo
`principal` sin arrancar. El proceso queda en el grupo que se pide y se
llama como `nombre`. No arma canal ni mensaje inicial: eso lo hace quien
carga (la biblioteca, `lanzar`), y el hilo lo arranca él con
`ProcesoIniciar`. Si algo falla después de crear el proceso, se termina con
`-(error)` y se registra. La llamada (en `llamadas/tareas.rs`) pide el grupo
con `ADMINISTRAR` y la memoria con `LEER`, y copia el ELF (hasta
`MAX_ELF_CARGA` y no más que la memoria) antes de validarlo.

### Mensaje inicial (`mensaje.rs`)
`MensajeInicial { version: VERSION_INTERFAZ, cantidad_manijas, pagina_tiempo,
base_programa }` y un `ManijaInicial` por manija, en este orden, que es el de
las manijas del mensaje:

| Papel | Objeto | Derechos | Nombre / índice |
|---|---|---|---|
| `PROCESO_PROPIO` | su proceso | por defecto | nombre del proceso |
| `HILO_PROPIO` | su hilo principal | por defecto | `principal` |
| `ESPACIO_PROPIO` | su espacio | por defecto | — |
| `GRUPO_RAIZ` | grupo raíz | por defecto | — |
| `RECURSO_RAIZ` | `Recurso::raiz()` | por defecto | — |
| `REGISTRO_PREVIO` | copia de `registro::registro_previo()`, si sobrevivió y no está vacío | sin escribir ni ejecutar | — |
| `PROGRAMA` | copia de cada otro archivo del paquete (índice 1 en adelante) | sin escribir ni ejecutar | nombre del archivo, índice en el paquete |

Las memorias tienen el tamaño en páginas enteras; los bytes de más son cero.
Los bytes se arman campo por campo en little endian; una comprobación al
compilar detiene la construcción si cambian el tamaño o los desplazamientos
de `MensajeInicial` o `ManijaInicial`, o si el mensaje más grande posible (6
manijas fijas y 31 archivos) no cabe en un mensaje de canal.

### Arranque del hilo
`Hilo::iniciar_primero(entrada, tope de la pila, rdi = manija del canal
inicial, rsi = base de carga)`, después de devolver el paquete. Se registra el
programa cargado, la base, el tamaño de la imagen y del ELF, la cantidad de
segmentos y reubicaciones, la entrada, la pila, la página de tiempo y cuántas
manijas se entregaron.

## Se toca libremente
Los cuerpos de las funciones mientras cumplan esta hoja; `TAMANO_PILA`,
`NOMBRE_HILO`, `ALINEACION_MAXIMA` y `TAMANO_MAXIMO_IMAGEN` (esta no puede
pasar de 1 GiB mientras la biblioteca de usuario suponga que la entrada está a
menos de 1 GiB de la base).

## No tocar sin revisar
- `mensaje.rs#bytes`: es la mitad del núcleo del contrato con
  `usuario/biblioteca/src/entrada.rs`, que exige versión igual, cantidad de
  manijas igual a la anunciada y largo exacto de cabecera más descriptores.
- `imagen.rs#validar`: cada regla evita cargar algo que quedaría mal sin que
  nada lo diga (punteros sin reubicar, páginas escribibles y ejecutables,
  dependencias que no existen).

## Dónde tener más cuidado
- `iniciar` lee `InfoArranque` y el paquete por el mapa directo: después de
  `memoria::liberar_datos_arranque()` esa memoria es de otros. Retener los
  archivos protege el paquete, no a `InfoArranque`.
- El orden de las manijas del mensaje tiene que ser el de sus descriptores
  (`mensaje::manijas` sigue el orden de las entregas).
- Mientras el mensaje no se lee, el proceso se sostiene en un ciclo (su canal
  guarda el mensaje con la manija del propio proceso); si el proceso termina
  antes de leerlo, cerrar su tabla cierra el canal y rompe el ciclo.
- Los objetos de memoria se crean sin hilo actual, así que no se cargan a
  ningún grupo.

## Pruebas
Las comprobaciones automáticas vienen apagadas
([D-038](../decisiones/D-038.md)). En la máquina de César, arrancando desde
USB:
- El registro muestra «inicio» cargado con su base, imagen, segmentos,
  reubicaciones, entrada, pila, página de tiempo y manijas, y los KiB devueltos
  del paquete; `memoria::estadisticas()` no conserva nada del paquete retenido.
- `inicio` comprueba en su sección «arranque» la versión del mensaje y que
  llegaron el proceso, el hilo, el grupo raíz y el recurso raíz, y lista los
  archivos del paquete y el registro previo.
- Un `inicio.elf` con un segmento escribible y ejecutable, una reubicación de
  otro tipo o enlazado con intérprete detiene el arranque con la pantalla de
  fallo y el motivo exacto en el registro.
- Un fallo de `inicio` en modo usuario se muestra con sus símbolos.
