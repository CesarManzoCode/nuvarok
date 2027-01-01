---
id: programas
tipo: declaracion
capa: base
codigo: nucleo/src/programas/
depende_de: [nucleo, comun, memoria, tareas, objetos, registro, azar, volcado]
decisiones: [D-029, D-035, D-045]
errores: [E-191, E-242, E-266]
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
2026-12-19, y carga de un static-pie en el espacio de cualquier proceso
pedida desde modo usuario con `ProcesoCargar` (el mismo día, para que
`inicio` arranque los servicios del paquete, como
[politica-energia](politica-energia.md), [administrador](administrador.md) y
[usb](usb.md), y el [cargador-dinamico](cargador-dinamico.md)); las dos usan el mismo
cargador. `ProcesoCargar` es la parte del núcleo del mecanismo único con que
un programa arranca otro ([D-017](../decisiones/D-017.md),
[E-002](../errores/E-002.md)); el resto (proceso, hilo, mensaje inicial,
canal y arranque) lo arma la biblioteca de usuario, `lanzar`. Sigue la convención «Arranque de hilos y programas» de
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
| `cargar_en(&Arc<Proceso>, &ObjetoMemoria, desplazamiento, largo) -> Result<Imagen, Error>` | Lo que hace `ProcesoCargar`: carga un static-pie en el espacio de otro proceso. Ver «Carga en otro proceso». |
| `Imagen` | `{ base, entrada, tamano_imagen, pila, tope_pila, pagina_tiempo }`: dónde quedó una imagen cargada. |

El mayor ELF que acepta `cargar_en` es `comun::llamadas::MAX_BYTES_PROGRAMA`
(256 MiB).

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
- El archivo se lee completo a una `zona_nucleo::Seguida`, así que cabe cualquiera
  hasta `MAX_BYTES_PROGRAMA` ([E-266](../errores/E-266.md)).
- Proceso `inicio` (nombre del archivo sin `.elf`) en el grupo raíz con
  `Proceso::nuevo` y un `Espacio::nuevo(None)`.
- Base aleatoria uniforme (`azar`, con descarte para no favorecer posiciones)
  entre todas las que dejan la imagen entera en un tramo de
  `Espacio::tramos_de_programa` con una página libre a cada lado, múltiplo de la
  mayor alineación de los segmentos: todo el espacio de usuario o, con huésped,
  la zona anfitriona ([E-242](../errores/E-242.md)). Si el lugar está ocupado
  prueba otro, hasta 64 veces (`SinRecursos`); si no cabe, `FueraDeRango`.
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

### Carga en otro proceso (`cargar_en`, llamada `ProcesoCargar`)
- La carga de la imagen es una sola, `carga::cargar_imagen(plan, proceso,
  espacio, cargo) -> Imagen`: base aleatoria, segmentos, reubicaciones, mapeo
  con W^X y RELRO, pila, página de tiempo y símbolos, todo como arriba. La
  usan `inicio` (`armar`, sin cargo) y `cargar_en`.
- `cargar_en` copia `[desplazamiento, desplazamiento + largo)` de la memoria
  (`largo` 0: `ArgumentoInvalido`; un rango fuera de la memoria o de más de
  `MAX_BYTES_PROGRAMA`: `FueraDeRango`; reserva con `try_reserve`,
  `SinMemoria` si no hay), pasa `Elf::leer` e `imagen::validar` (las mismas
  reglas que `inicio`: un programa con intérprete o con bibliotecas se
  rechaza con `FormatoInvalido`) y carga.
- La memoria de la imagen, de la pila y de la copia del ELF se carga al grupo
  del proceso cargado (`ObjetoMemoria::nueva_anonima_de`), no al de quien
  llama: la paga el programa cargado.
- En un proceso con huésped todo queda en la zona anfitriona. Con las ranuras
  252..248, que dan la vuelta, le quedan 4 en medio (2 TiB) para el programa, su montón y sus pilas, y al
  huésped lo demás desde `USUARIO_INICIO` (`0x10000`) ([E-488](../errores/E-488.md)).
- No crea hilos, canales ni manijas: eso lo hace quien llama (modelo de crear
  el proceso vacío y llenarlo desde afuera; en la biblioteca, `lanzar`). Si
  falla a medias, lo mapeado queda en el espacio del proceso y quien llama
  decide si lo termina. El resultado y cada rechazo quedan en el registro.
- Así el núcleo carga solo static-pie; los programas con bibliotecas los
  carga el cargador dinámico de modo usuario, que el núcleo carga como
  cualquier static-pie (como su intérprete, `PT_INTERP`).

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
| `ARRANQUE` | `DatosArranque`: si se pidieron las pruebas o la depuración por red, y el GUID de la partición de arranque | sin escribir ni ejecutar | — |
| `REGISTRO_PREVIO` | copia de `registro::registro_previo()`, si sobrevivió y no está vacío | sin escribir ni ejecutar | — |
| `VOLCADO_PREVIO` | copia del volcado del fallo del arranque anterior (`fallos::volcado::previo()`), si valida; después se borra en la región ([volcado](volcado.md)) | sin escribir ni ejecutar | — |
| `PROGRAMA` | copia de cada otro archivo del paquete (índice 1 en adelante) | sin escribir ni ejecutar | nombre del archivo, índice en el paquete |

Un programa que arranca otro con `lanzar` arma el mensaje del mismo modo en
modo usuario (ver la declaración [biblioteca](biblioteca.md)).

Las memorias tienen el tamaño en páginas enteras; los bytes de más son cero.
Los bytes se arman campo por campo en little endian; una comprobación al
compilar detiene la construcción si cambian el tamaño o los desplazamientos
de `MensajeInicial` o `ManijaInicial`, o si el mensaje más grande posible (8
manijas fijas y 120 archivos) no cabe en un mensaje de canal.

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
- Los objetos de memoria de `inicio` se crean sin hilo actual y se piden
  con `nueva_anonima_de(…, None)`: no se cargan a ningún grupo. Los de
  `ProcesoCargar` se cargan al grupo del proceso cargado; si se pidieran con
  `nueva_anonima`, los pagaría el grupo de quien llama.
- `ProcesoCargar` copia el ELF entero al montón del núcleo mientras carga
  (hasta `MAX_BYTES_PROGRAMA`), además de la copia para los símbolos.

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
- `inicio`, sección «política de energía»: `lanzar` de un ELF inválido falla
  en `ProcesoCargar` con `FormatoInvalido` (y el canal cuya copia se
  entregaba sigue del llamador); `ProcesoCargar` rechaza un largo y un
  desplazamiento fuera de la memoria (`FueraDeRango`) y un largo 0
  (`ArgumentoInvalido`); `politica-energia.elf` se lanza con su canal y dos
  recursos y responde por su canal.
- `inicio`, sección «modo huésped»: una copia de `inicio` se carga en un proceso
  con huésped en 252..248 y comprueba dónde quedó cada cosa.
- `inicio`, secciones «cargador dinámico», «administrador de aparatos» y «USB»:
  `ProcesoCargar` en un proceso vacío (y el rechazo de un programa con
  intérprete), y los servicios lanzados con `lanzar`.
