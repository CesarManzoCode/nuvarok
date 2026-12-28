---
id: anfitrion
tipo: declaracion
capa: pieza
codigo: usuario/anfitrion
depende_de: [comun, biblioteca, administrador, controlador, catalogo, disco, usb, red, sonido, video, buses, camara, entrada, aparatos, programas, llamadas, wifi, impresion, integracion]
decisiones: [D-011, D-012, D-017, D-021, D-029, D-030, D-031, D-035, D-045, D-059, D-061]
errores: [E-045, E-046, E-047, E-048]
zonas_protegidas:
  - ruta: usuario/anfitrion/src/lib.rs#planificar
    huella: ""
    motivo: "Reparte los manejadores en procesos: los que comparten algún grupo de aislamiento (directamente o por medio de otro) van al mismo conjunto. Un manejador que comparte grupo y corre en otro proceso deja el grupo con dos dueños: el administrador le da `Ocupado` o, si no, la IOMMU no ve el DMA de igual a igual entre sus funciones (I-012, sección 7). `inicio` lanza lo que esta función dice."
  - ruta: usuario/anfitrion/src/lib.rs#servir_red
    huella: ""
    motivo: "Le dice al servicio de red qué funciones de su grupo maneja este mismo proceso (los de los manejadores que corren juntos, por `Asignador`). Con eso la Ethernet se toma aunque su grupo tenga almacenamiento o USB. Si se le dijera más de lo que el proceso maneja, la regla de `red.md` (`gestor.rs#grupo_seguro`) dejaría de proteger los discos del grupo."
---

# anfitrion

Anfitrión de manejadores de aparatos de modo usuario (`usuario/anfitrion`,
crate `anfitrion`, programa `anfitrion.elf` del paquete de arranque). Corre
varios manejadores (`disco`, `usb`, `red`, `sonido`, los que se agreguen) en un
solo proceso, cada uno en su propio hilo, cuando los aparatos que manejan
comparten un grupo de aislamiento de la IOMMU. Es una pieza de modo usuario
sobre los mecanismos del núcleo ([D-021](../decisiones/D-021.md),
[D-031](../decisiones/D-031.md)); el núcleo no sabe de él. Resuelve con un
principio general, no con un caso suelto ([D-017](../decisiones/D-017.md),
[E-002](../errores/E-002.md)): **los manejadores cuyos aparatos comparten grupo
de aislamiento corren en un mismo proceso, que es el único dueño del grupo.**
Investigación: [I-012](../investigacion/externa/I-012.md), sección 7.

Por qué: la IOMMU no ve el DMA de igual a igual entre funciones de un mismo
grupo, así que un grupo no se puede dar a dueños distintos con la protección
completa. En la máquina de César el SATA del chipset (`1022:43b8`, `01:00.1`),
el USB del chipset (`1022:43bc`, `01:00.0`) y la Ethernet Realtek
(`10ec:8168`, `05:00.0`) están en el grupo 8. El
[administrador](administrador.md) da un grupo entero a un solo dueño; con
`disco`, `usb` y `red` como procesos distintos, el primero tomaba su
controlador y los otros recibían `Ocupado` ([E-045](../errores/E-045.md)).

## Qué hace y qué promete

### Biblioteca (`lib.rs`)
- `MANEJADORES`: la tabla de manejadores que el anfitrión sabe correr. Cada
  entrada trae el nombre de su canal de servicio (`disco`, `usb`, `red`,
  `sonido`, `video`, `buses`, `camara`, `wifi`, `entrada`, `impresion`), su archivo propio en el paquete de arranque, cómo llama su
  programa propio a la conexión con el administrador, `usa` (qué aparatos de
  la lista del administrador maneja; cada manejador la define junto a sus
  constantes: `usb::usa`, `sonido::usa`, `video::usa`), `familias` (de qué familias de
  módulos es: maneja además los aparatos que el catálogo les asigna; `red`, `disco`, `usb`, `sonido`, `video`, `wifi`, `camara`
  y `buses`, `usbc` y `thunderbolt` del servicio [buses](buses.md), `impresion` la suya), `cuando` (si se lanza siempre,
  solo con un aparato suyo, como [camara](camara.md), o además cuando un cliente le habla, como `impresion` y
  `buses`),
  los `recursos` de más que pide (el video: `pantalla`, `memoria-fisica` y `puertos-video`; `disco`: `puertos-disco`, `interrupciones-disco` y `acpi-disco`; `buses`: `puertos` y
  `memoria-chipset`; `camara`: el ACPI `equipo-camara`, para leer el SMBIOS; en un mismo proceso se reparten por su nombre, que no se repite), qué
  `archivos` usa (el video: su microcódigo `gpu-*.bin`), `cliente_de` (el
  nombre del canal de servicio de otro manejador del que este es cliente:
  `usb` lo es de `red`, para registrar las interfaces RNDIS, y `wifi` también, para ofrecer
  las suyas, e `impresion`, para sus equipos de red; `entrada` lo es de `usb`, para sus teclas y ratones) y `servir`, que
  además de su canal, su conexión con el administrador y los aparatos del
  proceso recibe sus `Enlaces`.
  Un manejador nuevo se agrega aquí y queda cubierto por el reparto.
- `Asignador`: a qué manejador le toca un aparato, según `usa` y, si ninguno lo conoce
  por sí mismo, la familia que diga el [catálogo](catalogo.md). Sin catálogo solo cuenta `usa`.
  La identidad de los que no son PCI no va en la lista: `aprender` se la pide al
  administrador antes de decidir.
- `planificar(lista, asignador)`: reparte los manejadores en conjuntos. Dos manejadores
  quedan juntos si algún aparato de uno y alguno del otro son el mismo o
  tienen el mismo grupo distinto de 0; la relación es transitiva. Devuelve
  conjuntos de índices de `MANEJADORES`, cada uno en orden y en el orden de su
  primer índice. Uno de un solo manejador corre como programa propio; uno de
  varios, en un anfitrión. Un manejador sin aparatos en la lista queda solo.
  `aparatos_de` da los aparatos de un manejador.
- `Enlaces`: las conexiones que el anfitrión da a un manejador de las que lo
  unen con otro de su proceso: `servicio` (para un cliente: su conexión con el
  servicio de aquel) y `clientes` (para un servidor: los extremos que sus
  clientes del mismo proceso usan con él), y los `recursos` y `archivos` que
  ese manejador pidió, de los que llegaron al proceso.
- `NOMBRE_CANAL_ADMINISTRADOR` (`administrador`), `NOMBRE_PROCESO`
  (`anfitrion`) y `ARCHIVO` (`anfitrion.elf`).

### Programa (`main.rs`)
Lo lanza `inicio` con `biblioteca::lanzar`. Su mensaje inicial trae un
`papel::RECURSO` `energia` (un recurso de energía, opcional) y, todas
`papel::CANAL`:
- `administrador`: una conexión con el administrador. Opcional: sin ella los
  manejadores que necesitan al administrador (todos menos `red`) no arrancan y
  lo dicen completo.
- `cliente-<nombre>` (`PREFIJO_ENLACE`): para un manejador con `cliente_de` cuyo servidor
  corre en otro proceso, su conexión con él.
- `catalogo`: una conexión con el catálogo, si alguno tiene `familias`; la comparten.
- una por manejador, con el nombre de su canal de servicio: el extremo donde
  atiende a sus clientes. Solo corren los manejadores cuyo canal llega. Un
  canal con otro nombre se cierra y se avisa.

Antes que nada toma el recurso de energía y pone en marcha la central de
`biblioteca::energia` del proceso: el núcleo entrega los eventos de energía por
proceso, así que el anfitrión se suscribe una sola vez y reparte `SUSPENDIENDO`
y `REANUDADO` a un oyente por manejador (cada manejador pide el suyo en su
`servir`; [E-048](../errores/E-048.md)). Sin el recurso lo dice y los
manejadores corren sin saber cuándo reanudar. Sin ningún canal de servicio
termina con `-(NoEncontrado)`. Si hay conexión con
el administrador, abre con `CONECTAR_MISMO_DUENO` una conexión por manejador
(todas cuentan como un solo dueño para la regla del grupo del administrador) y
corre cada manejador en un hilo con 1 MiB de pila (la del hilo principal de
cualquier programa), con la función `servir` de su biblioteca: el mismo código
que cada uno corre como programa propio. Cada manejador recibe además la lista
de aparatos que maneja el proceso entero. Si un manejador con `cliente_de`
(`usb`) corre junto con el servidor que nombra (`red`), crea un par de canales
y da un extremo al cliente (como su conexión con ese servicio) y el otro al
servidor, que lo atiende como una conexión más; si el servidor no está en el
proceso, usa la que `inicio` le haya pasado como `cliente-<nombre>`, y sin ella corre
igual. El hilo principal espera a todos: el
proceso vive mientras viva algún manejador y termina con el primer código
distinto de 0 (o 0). Cada manejador escribe sus propios fallos; el anfitrión
escribe cuál terminó y con qué código.

### Qué cambia para cada manejador
- Todos: cada uno se registra como oyente de energía en su `servir` (el mismo
  código que como programa propio, que también recibe el recurso de energía
  de `inicio`); el anfitrión no sabe de qué trata cada reanudación.
- `disco`: recibe la conexión con el catálogo, de donde salen sus módulos.
- `entrada`: recibe la conexión con el catálogo y, por programa propio, la de
  `usb`. No se enlaza dentro de un anfitrión con `usb` ([entrada](entrada.md)).
- `sonido`: es el mismo `servir`, con `VecinoPropio`, que dice si un aparato del
  mismo grupo lo maneja este proceso (las funciones de audio de una gráfica).
- `usb`: recibe, si `red` corre en el mismo anfitrión, su conexión con `red`
  (`usb::servir(canal, administrador, Some(red), catalogo)`); con ella registra las
  interfaces RNDIS del celular. Sin `red` en el proceso, usa la conexión que mande `inicio`. Con el catálogo
  carga los anfitriones USB que no son xHCI.
- `red`: recibe `VecinoPropio` (`red::servir_en_anfitrion`), que dice si una
  función del grupo de la Ethernet la maneja este proceso (`servir_red`), y
  los extremos de las conexiones de `usb` (`Enlaces::clientes`), que atiende
  como cualquier otro cliente.
  Su regla de `grupo_seguro` no cuenta esas funciones; las demás de
  almacenamiento, pantalla o USB siguen impidiéndole tomar la Ethernet.
- `wifi`: el mismo `servir` ([wifi](wifi.md)), con su conexión con `red` por el mismo
  camino que `usb`.
- `impresion`: el mismo `servir` ([impresion](impresion.md)). No toma aparatos PCI, así que no
  comparte grupo y en la práctica corre siempre como programa propio.
- Las secciones de prueba de cada manejador en `inicio` siguen hablándole por
  su canal de servicio.

**Mediciones** ([medicion](medicion.md), opción de arranque `medir`): cada hilo dice qué servicio es, para que las peticiones de cada uno se cuenten aparte.
- `integracion` ([declaración](integracion.md)) es un manejador más; fuera de una máquina
  virtual nadie lo pide.

## Se toca libremente
- Los textos de los fallos y el tamaño de la pila de cada hilo (mientras no
  baje de lo que usan los servicios).
- Agregar entradas a `MANEJADORES`.

## No tocar sin revisar
- `lib.rs#planificar` y `lib.rs#servir_red`: ver las zonas protegidas.
- El nombre de los canales del mensaje inicial: los comparten `inicio` y el
  anfitrión.

## Dónde tener más cuidado
- **Un pánico en un hilo termina el proceso entero** (el manejador de pánico de
  la biblioteca termina el proceso con -1): caen todos los manejadores del
  anfitrión. Los manejadores no comparten estado salvo el asignador y la
  consola.
- **Los manejadores arrancan a la vez.** Piden sus aparatos al administrador
  por conexiones distintas; el administrador atiende de a una petición, así
  que el orden entre ellos no está fijado.
- **El anfitrión no verifica que los aparatos de un conjunto estén en el mismo
  grupo:** se fía de la lista que le dio `inicio` (`planificar`). Un conjunto
  mal armado no rompe la seguridad (juntar de más solo mezcla manejadores en un
  proceso) pero dejar fuera a uno que comparte grupo sí da `Ocupado`.
- **Lanzar tarde o temprano.** El anfitrión arranca todos sus manejadores
  juntos, en el momento en que `inicio` lanza el primero de su conjunto. Un
  manejador cuyas pruebas esperaban otro momento (sonido va después de la
  prueba de aparatos) arranca antes si comparte conjunto; ver [inicio](inicio.md).
- **Hibernar no congela al anfitrión.** El servicio `hibernar` escribe la
  imagen por el servicio de disco, que corre aquí, y le pide al núcleo que no
  congele este proceso (`inicio` toma el proceso del reparto de manejadores,
  [E-047](../errores/E-047.md)). Por eso `usb` y `red` tampoco se congelan
  mientras se escribe la imagen: siguen atendiendo (con sus aparatos quietos
  desde `SUSPENDIENDO`) y dependen de que `energia` les avise `REANUDADO`.
- **`CONECTAR_MISMO_DUENO` solo se da dentro del proceso.** Las conexiones que
  abre el anfitrión nunca se entregan a otro proceso (ver
  [administrador](administrador.md)).

## Pruebas
Las ejercita `inicio` (declaración [inicio](inicio.md)): la sección
«manejadores de aparatos» muestra el reparto de esta máquina (cada manejador
con sus aparatos y grupos, y los procesos resultantes) y las secciones `disco`,
`red`, `sonido` y `usb` ejercitan cada manejador por su canal de servicio,
corra solo o en el anfitrión. El anfitrión con
`disco`, `usb` y `red` corre en la máquina real.
