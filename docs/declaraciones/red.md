---
id: red
tipo: declaracion
capa: pieza
codigo: usuario/red
depende_de: [comun, biblioteca, administrador, aparatos, programas, llamadas]
decisiones: [D-011, D-012, D-017, D-021, D-029, D-030, D-031, D-035, D-045]
errores: [E-045, E-046]
zonas_protegidas:
  - ruta: usuario/red/src/protocolo.rs#formas
    huella: ""
    motivo: "La forma en bytes de las peticiones, respuestas, cabeceras de trama y de datagrama, avisos e `InfoInterfaz` la comparten el servicio, su biblioteca cliente y los programas que le entregan interfaces (el manejador RNDIS del teléfono, la depuración por red). Los tamaños se comprueban al compilar; cambiar un campo o un número de operación o de motivo rompe a todos esos programas sin que el compilador lo note."
  - ruta: usuario/red/src/servicio.rs#grupo_seguro
    huella: ""
    motivo: "Decide si el servicio se atreve a pedir la Ethernet integrada: la rechaza si alguna función de su grupo de aislamiento es de almacenamiento, pantalla o USB que no maneja este mismo proceso (el anfitrión le dice cuáles maneja, `VecinoPropio`: un grupo con un solo dueño no cruza DMA entre dueños). El núcleo ve al servicio como dueño de todo lo que obtiene, así que esa regla solo la cumple este servicio; aflojarla pone en riesgo los discos y lo demás del grupo."
  - ruta: usuario/red/src/rtl8168.rs#anillos
    huella: ""
    motivo: "El orden de las escrituras en los descriptores (dirección y largo antes que el bit de dueño `OWN`, barreras antes de avisar al chip) y la dirección de bus de cada búfer, que sale de `DominioFijar`. Un orden distinto hace que el chip lea un descriptor a medias o escriba por DMA donde la IOMMU no lo permite."
  - ruta: usuario/red/src/pila.rs#dhcp
    huella: ""
    motivo: "El cliente DHCP decide cuándo se pierde y cuándo se pide la dirección (NAK, T1, T2, vencimiento, caída del enlace). Un error aquí deja la máquina sin dirección o con una que ya no es suya."
---

# red

Red en modo usuario (`usuario/red`, crate `red`, programa `red.elf` del
paquete de arranque). Hecha en modo usuario y sin código de Linux
([D-011](../decisiones/D-011.md), [D-021](../decisiones/D-021.md)): el núcleo
solo reparte procesador, memoria y aparatos; el manejador de la Ethernet, la
pila IPv4 y el servicio viven en este programa. Investigación:
[I-028](../investigacion/externa/I-028.md).

Tiene cuatro partes:
- el **manejador del Ethernet Realtek RTL8168/8111** (`rtl8168.rs`), el de la
  máquina de César (RTL8111H, `10ec:8168`);
- la **pila IPv4 mínima** (`trama.rs` para los formatos, `pila.rs` para el
  comportamiento): ARP, IPv4, ICMP eco, UDP, DHCP, rutas y DNS;
- el **servicio** `red` (`servicio.rs`, `main.rs`): un canal por cliente, las
  interfaces, los sockets UDP y los avisos;
- la **biblioteca cliente** (`cliente.rs`, `protocolo.rs`), la que usan los
  demás programas.

## Qué hace y qué promete

### Arranque
Todo el servicio es la función de biblioteca `red::servir(canal,
administrador: Option<Canal>) -> i64` (`manejador.rs`): no vuelve mientras el
servicio viva y devuelve `-(Error)` si no puede arrancar. La llama `main.rs`
(el programa `red.elf`) o el [anfitrion](anfitrion.md), que la corre en un hilo
con `red::servir_en_anfitrion` cuando los aparatos de otro manejador comparten
grupo de aislamiento con la Ethernet ([E-045](../errores/E-045.md),
[E-046](../errores/E-046.md)); ésta recibe además `VecinoPropio`, un predicado
que dice qué funciones del grupo maneja el mismo proceso (ver
`servicio.rs#grupo_seguro`), y `conexiones_propias`: extremos de canal que el
anfitrión le da de otros manejadores de su proceso (`usb`), que atiende como
una conexión más (`servir` las deja vacías). `red::usa` dice qué aparatos maneja
(`10ec:8168`). Como programa propio, su mensaje inicial trae dos
manijas, las dos `papel::CANAL`; el anfitrión le da lo mismo con otros medios:
- con nombre `red`: la primera conexión con el servicio (obligatoria; si
  falta, escribe qué faltó y termina con `-(NoEncontrado)`);
- con nombre `administrador`: una conexión con el
  [administrador de aparatos](administrador.md), por donde pide la Ethernet.
  Es opcional: sin ella el servicio corre sin Ethernet integrada (solo con
  interfaces externas).

Al arrancar pide la lista de aparatos al administrador y por cada función
`10ec:8168` crea una interfaz integrada (`ethernet0`, `ethernet1`…, en el
orden de las rutas del administrador). Cada una pide su aparato por nombre, lo
mapea y arranca el manejador. Si algo falla, la interfaz queda creada, sin
enlace, con el motivo completo en su diario (`DETALLE`) y en la pantalla
(D-035). Un aparato que el administrador no entrega o que desaparece se
reintenta cada 2 segundos, hasta 30 veces.

### Interfaces
Cada interfaz tiene `id` (número que no se reutiliza), nombre, tipo, MAC, MTU,
estado del enlace (hay, velocidad, dúplex), configuración IP, estado DHCP,
contadores y un diario. Dos tipos (`protocolo::tipo_interfaz`):
- **Integrada** (1): la Ethernet de la máquina, con el manejador `rtl8168`.
- **Externa** (2): la entrega otro programa por un canal de tramas
  (`REGISTRAR`). Nombre pedido por quien la registra (`externa` si viene
  vacío; si el nombre ya existe se le agrega un número). Es el mecanismo del
  manejador RNDIS del teléfono Samsung (04e8:6864), que vive en
  `usuario/usb` (clase `rndis`, declaración [usb](usb.md)) y registra su
  interfaz con el nombre `rndis`, y sirve para cualquier otro medio.

Hasta que el medio informa el enlace, la interfaz cuenta como sin enlace y no
se envía nada por ella. La máquina de César no tiene cable en la Ethernet: el
servicio arranca igual, la interfaz queda «sin enlace» y, cuando el cable
aparece, el manejador lo nota (interrupción `LinkChg` y una lectura del estado
del PHY cada segundo), la interfaz sube y empieza el DHCP sola.

### Protocolo de tramas (interfaz externa)
`REGISTRAR` lleva `CuerpoRegistrar` (MAC, MTU de 576 a 1500, nombre) y un
extremo de canal nuevo; el otro extremo es el del proveedor
(`InterfazExterna`). Por ese canal, cada mensaje empieza con `CabeceraTrama`
(8 bytes: `tipo` u16, relleno u16, `valor` u32; orden del procesador):

| `tipo` | Sentido | Contenido |
|---|---|---|
| `TRAMA` (1) | los dos | sigue una **trama Ethernet completa** (destino, origen, tipo y carga; sin CRC; de 14 a 1514 bytes). Del proveedor a `red`: lo que llegó por su medio. De `red` al proveedor: lo que hay que sacar. Las tramas de `red` ya llevan relleno hasta 60 bytes. |
| `ENLACE` (2) | del proveedor a `red` | `valor`: bit 0 = hay enlace; bits 8–9 = dúplex (0 no se sabe, 1 medio, 2 completo); bits 16–31 = velocidad en Mbit/s. Sin cuerpo. |

- Si el proveedor cierra su extremo, la interfaz se quita con su dirección y
  sus rutas; los sockets ligados a ella siguen abiertos y vuelven a elegir
  ruta. Si `red` termina, el proveedor ve `ParCerrado`.
- Una trama que no cabe en la cola del canal se descarta y se cuenta.
- Una interfaz sin enlace no manda tramas al canal.

El proveedor se escribe con `Cliente::registrar_externa(nombre, mac, mtu)` →
`InterfazExterna` (`entregar_trama`, `informar_enlace`, `esperar_trama`,
`leer_trama`, `canal`).

**El proveedor RNDIS del celular** (`usb`, [I-031](../investigacion/externa/I-031.md)):
recibe una conexión con `red`: de `inicio` (canal `red` en su mensaje inicial,
`usb::NOMBRE_CANAL_RED`) si corre como programa propio, o del
[anfitrion](anfitrion.md) (un par de canales, uno de cuyos extremos atiende
`red` como conexión) si corren en el mismo proceso; por eso `red` se lanza
antes que `usb`. Registra la
interfaz cuando el celular ya contestó su MAC y su MTU (el MTU lo acota a
1500), informa el enlace con la velocidad que dijo el celular y dúplex
completo, entrega cada trama que le llega por USB y lee las tramas que `red`
quiere sacar. Cuando se desconecta el celular suelta el canal y `red` quita la
interfaz como en cualquier proveedor. `red` no sabe nada de RNDIS ni de USB.

### Protocolo del servicio (`red::protocolo`)
Por un canal, con `CanalLlamar` (la biblioteca pone el identificador de
transacción). Cada petición empieza con `Peticion` (16 bytes: `operacion`,
`interfaz`, `socket`, `valor`); cada respuesta con `Respuesta` (32 bytes:
`estado` = 0 o `-(Error)`, `motivo`, `total`, `cantidad`, `a`, `b`), seguida de
lo que devuelva la operación. El `motivo` (`protocolo::motivo`) dice más que el
`Error` del núcleo, que no se amplía: 1 `SIN_ENLACE`, 2 `SIN_DIRECCION`, 3
`SIN_RUTA`, 4 `ARP_SIN_RESPUESTA`, 5 `SIN_RESPUESTA`, 6 `PUERTO_OCUPADO`, 7
`SOCKET_INEXISTENTE`, 8 `INTERFAZ_INEXISTENTE`, 9 `DATAGRAMA_GRANDE`, 10
`INALCANZABLE`, 11 `COLA_LLENA`, 12 `FALLO_DE_ENVIO`, 13 `LIMITE`. En el
cliente salen como `ErrorRed`.

| Operación | Petición | Respuesta |
|---|---|---|
| `INTERFACES` (1) | `valor` = primera | `total`, `cantidad` y hasta 64 `InfoInterfaz` (176 bytes) |
| `REGISTRAR` (2) | `CuerpoRegistrar` + manija de canal | `a` = id de la interfaz |
| `ABRIR_UDP` (3) | `interfaz` (0 o la que liga), `valor` = puerto (0 = uno libre) | `a` = id del socket, `b` = puerto; el canal del socket (movido) |
| `ENVIAR_UDP` (4) | `socket` + `CuerpoEnviar` + carga | vacía; el resultado del envío |
| `CERRAR_UDP` (5) | `socket` | vacía |
| `PING` (6) | `CuerpoPing` | cuando llega el eco o vence el plazo: `a` = ns de ida y vuelta, `b` = TTL \| bytes << 16 |
| `CONECTAR` (7) | manija de canal | vacía; ese canal queda como otra conexión |
| `DHCP` (8) | `interfaz` | vacía; descarta la dirección y la pide por DHCP |
| `FIJAR` (9) | `interfaz` + `CuerpoFijar` | vacía; dirección fija (deja el DHCP); todo en 0 la quita y vuelve a DHCP |
| `RUTAS` (10) | — | `EntradaRuta` (24 bytes) por ruta |
| `DNS` (11) | — | `EntradaDns` (8 bytes) por servidor, en el orden en que se consultan |
| `SUSCRIBIR` (12) | manija de canal | vacía; desde entonces un `EventoRed` (16 bytes) por mensaje |
| `DETALLE` (13) | `interfaz` | texto UTF-8: chip, versión, registros, anillos, interrupción, contadores y el diario del arranque |
| `ENERGIA` (14) | — | los 40 bytes de `biblioteca::energia::InformeEnergia`: si el servicio oye los eventos de energía y cuántas veces los recibió y volvió a tomar la Ethernet |

Avisos (`protocolo::evento`): 1 `INTERFAZ_NUEVA` (`valor` = tipo), 2
`INTERFAZ_QUITADA`, 3 `ENLACE` (`valor` 1 o 0), 4 `DIRECCION` (`valor` = la
dirección como u32 en orden de red, 0 si se perdió). Un suscriptor que no
recibe un aviso (cola llena o canal cerrado) deja de estar suscrito.

El cliente (`red::Cliente`) envuelve las catorce operaciones: `interfaces`,
`interfaz(nombre)`, `detalle`, `energia`, `registrar_externa`, `abrir_udp`, `enviar_udp`,
`cerrar_udp`, `ping`, `dhcp`, `fijar`, `quitar_fija`, `rutas`, `dns`,
`suscribir` → `Suscripcion` (`esperar(plazo)`), `conectar` y `conectar_canal`.
Espera cada respuesta hasta 5 segundos (más el plazo de un ping).

### Sockets UDP (lo que usará la depuración por red)
`abrir_udp(puerto, interfaz)` devuelve un `Socket`: un canal con el servicio.
Cada mensaje empieza con `CabeceraDatagrama` (20 bytes: `tipo`, `puerto`,
`direccion`, `local`, `puerto_local`, `interfaz`, `valor`) y sigue la carga:

- `RECIBIDO` (1), de `red` al cliente: `direccion` y `puerto` son el origen;
  `local` y `puerto_local`, a quién iba; `interfaz`, por cuál llegó.
- `ENVIAR` (1), del cliente a `red`: `direccion` y `puerto` son el destino;
  `interfaz` 0 elige la ruta y un id la fuerza. No hay respuesta si sale bien;
  si no pudo salir (sin enlace, sin dirección, sin ruta, ARP sin respuesta…)
  vuelve un `ERROR` (2) con el motivo en `valor` y el destino en
  `direccion` y `puerto`.

La carga mide a lo más `MAX_CARGA_UDP` = 1472 bytes (cabe sin fragmentar en
una trama de 1500). El puerto 0 pide uno libre (a partir de 49152). Un
puerto, un socket: abrirlo dos veces da `PuertoOcupado`. Soltar el `Socket` o
cerrar su canal lo cierra; `Cliente::cerrar_udp` lo cierra y espera a que el
puerto quede libre. Un socket sin interfaz (0) recibe de cualquiera; con una,
solo de esa. El socket se ve `LEGIBLE` cuando tiene un datagrama, así que se
puede esperar junto con otras cosas en un puerto de comunicación. Funciones:
`Socket::enviar_a`, `enviar_por`, `recibir(plazo)`, `leer`; y la síncrona
`Cliente::enviar_udp`, que devuelve el resultado del envío al momento.
Un datagrama que no cabe en la cola del canal se pierde (como en UDP) y se
cuenta en las estadísticas de la interfaz.

### Quién usa los sockets: la depuración por red y por USB
El programa [depuracion-red](depuracion-red.md) abre con `abrir_udp` el
puerto 20054 sin interfaz (0): recibe de cualquier interfaz que tenga
dirección. Por ahí pasa el transporte del depurador del núcleo hacia la
herramienta [puente-depuracion](puente-depuracion.md) de la computadora con
Arch, con su propio protocolo de paquetes numerados con acuse y reenvío.

**Por USB es el mismo camino.** Cuando el teléfono comparte su conexión por
USB (RNDIS), su manejador dentro de `usuario/usb` registra una interfaz
externa con `REGISTRAR`; para este servicio es una interfaz más, con su
DHCP, sus rutas y sus sockets. La depuración «por USB» es entonces el mismo
socket UDP de `depuracion-red` sobre esa interfaz: nada cambia en el
servicio, en el programa ni en el núcleo. Lo que hace falta del otro lado
es que la computadora con Arch alcance la dirección que el teléfono le dio a
Nuvarok; eso depende de la red del teléfono y no de Nuvarok (ver
[I-030](../investigacion/externa/I-030.md)).

### La pila (`pila.rs`, `trama.rs`)
- **Rutas.** No se guardan: se calculan de las interfaces con enlace y
  dirección. Por interfaz, la conectada (`dirección & máscara`) y, si tiene puerta de enlace, la de por defecto;
  las dos con métrica 100 si la interfaz es integrada y 200 si es externa. Se
  elige la ruta de máscara más larga y, a igual máscara, la de menor métrica.
- **DNS.** Los de las interfaces con dirección, ordenados por la métrica de su
  ruta por defecto (los de la mejor primero), sin repetir.
- **ARP.** Responde las solicitudes de su dirección; aprende solo de quien le
  habla a él o de quien ya conocía o esperaba (una tabla que cualquiera llena
  no sirve); vigencia de 300 s, 64 entradas por interfaz. Para enviar a un
  vecino que no conoce, deja el paquete esperando y pregunta: hasta 3
  solicitudes, una por segundo; si nadie contesta, avisa `ARP_SIN_RESPUESTA` a
  quien esperaba. Al tener dirección, anuncia con un ARP gratuito.
- **IPv4.** Cabecera de 20 bytes sin opciones, bit DF, TTL 64; recibe solo lo
  de su dirección, la difusión limitada y la dirigida, con la suma bien. Los
  fragmentos se descartan.
- **ICMP.** Contesta las solicitudes de eco; entrega las respuestas de eco al
  ping que las espera (identificador, secuencia y origen deben coincidir; una
  respuesta ajena no cuenta); un «destino inalcanzable» se lo dice al ping o
  al socket que lo causó. Un ping a una dirección propia o a `127.x.x.x` se
  contesta en el servicio sin sacar nada por ninguna interfaz.
- **UDP.** Suma con pseudocabecera al enviar y al recibir (la suma mala se
  descarta); entrega al socket que tenga el puerto.
- **DHCP** (cliente). DISCOVER, OFFER, REQUEST, ACK con las opciones 53, 1, 3,
  6, 50, 51, 54, 56, 58 y 59 (el REQUEST agrega 61, 55 y 12 «nuvarok»).
  Reintenta el DISCOVER con 4, 8, 16, 32 y 64 s; el REQUEST hasta 4 veces antes
  de volver a buscar. Con la dirección puesta guarda T1 y T2 (por omisión la
  mitad y siete octavos del arrendamiento): en T1 renueva por unicast con quien
  la dio, en T2 pide por difusión a cualquiera; un NAK o el vencimiento
  descartan la dirección y reinician. Arrendamiento infinito si el servidor
  manda `0xffffffff`. Si cae el enlace, la dirección de DHCP se pierde (la fija
  se queda) y al volver el enlace se vuelve a pedir.

### Manejador del Ethernet (`rtl8168.rs`)
Detalles de lo que hace al arrancar y de lo que no hace: el comentario del
módulo y [I-028](../investigacion/externa/I-028.md). En resumen: mapea el BAR de
registros, identifica el chip por `TxConfig`, reinicia, lee la MAC, pide
interrupción (MSI-X, si no MSI, si no de línea), reserva un solo bloque
contiguo de memoria (64 descriptores de recepción, 32 de envío, búferes de
2048 bytes), lo fija en el dominio DMA del aparato (cada dirección que el chip
usa sale de `DominioFijar`, con la IOMMU encendida), enciende el bus maestro,
programa los anillos, inicia el PHY con autonegociación 10/100/1000 y lee el
enlace. Al soltarlo, detiene el chip y el bus maestro. Muestra todos los pasos
y el error completo si uno falla.

### Dormir, hibernar y reanudar
El servicio se suscribe a los eventos de energía con un oyente de
`biblioteca::energia` (la central del proceso reparte `SUSPENDIENDO` y
`REANUDADO`; en el [anfitrion](anfitrion.md) comparte la suscripción con los
demás manejadores). Recibe el recurso de energía en su mensaje inicial (nombre
`energia`, `papel::RECURSO`) y lo observa en su puerto con la clave
`BASE_ENERGIA`. Sin ese recurso corre igual y lo dice: no sabrá cuándo
reanudar.
- `SUSPENDIENDO`: cada Ethernet integrada queda quieta (`Rtl8168::suspender`):
  avisos fuera, la cola de envío terminada (hasta 50 ms; lo que siga en ella
  se anota) y bus maestro apagado, así que no hay DMA. Mientras duerme, el
  manejador no toca ningún registro: no sondea el enlace, no atiende
  interrupciones y rechaza los envíos (`ErrorTx::Suspendido`). Luego da la
  conformidad. Las interfaces externas (RNDIS de `usb`) no tienen aparato
  propio y no se tocan.
- `REANUDADO` (despertó de S3 o de S4, o se canceló una suspensión o una
  hibernación, así que el chip puede estar intacto o reiniciado): `Rtl8168::reanudar`
  vuelve a encender el bus maestro y compara con lo programado el `ChipCmd`
  (transmisor y receptor), las direcciones de los dos anillos, la MAC, el modo
  C+ y la versión (`TxConfig`). Si el chip lo conserva, solo pide de nuevo la
  interrupción (el aparato pierde su MSI al reiniciarse) y habilita los avisos;
  el servicio recoge lo que ya había llegado y relee el enlace. Si no lo
  conserva, lo vuelve a tomar sobre la memoria de DMA que ya tenía fijada:
  reinicio, MAC devuelta a `IDR0..5` si faltaba, interrupción nueva, anillos
  armados otra vez, registros de operación y PHY con la autonegociación. Los
  envíos que estaban en la cola no se dan por enviados: se pierden, se cuentan
  y se dicen. El enlace queda «sin enlace» hasta que el PHY lo vuelva a ver y
  el servicio lo anuncia como caída (`cambio_enlace`), así que la pila descarta
  la dirección y los vecinos y pide otra por DHCP al volver, igual que cuando
  se desconecta y se conecta el cable. Lo que pasa queda en el diario de la
  interfaz (`DETALLE`); volver a tomar el chip, y cualquier fallo, además
  completo en pantalla.
- Si el chip no responde al reanudar (lecturas de todo unos) o no se puede
  volver a tomar, el servicio suelta el manejador y vuelve a pedir el aparato al
  administrador cada 2 s, como cuando un aparato se retira.
- `ENERGIA` informa de la suscripción y de los contadores.

**Lo que no hace, a propósito:** ahorro de energía (ASPM, EEE), parches del PHY
que Linux carga como firmware, las ventanas ERI/OCP de las versiones G y H,
sumas de comprobación por hardware, VLAN, tramas grandes (jumbo),
Wake-on-LAN. Recibe y envía tramas de hasta 1514 bytes.

### Lo que la pila no hace
Fragmentos IPv4 (ni reensamblar ni fragmentar), ICMP «puerto inalcanzable» al
recibir un datagrama sin socket, detección de dirección repetida por ARP, TCP,
IPv6, DNS (solo recibe las direcciones de los servidores; la consulta es de
quien las use).

## Se toca libremente
- Los textos de los diarios y de los fallos.
- Los límites `MAX_SOCKETS`, `MAX_PINGS`, `MAX_DIARIO`, `MAX_DETALLE` y los
  tiempos de ARP y DHCP, mientras se cumpla lo prometido arriba.
- La tabla de versiones del chip (`identificar`), con la regla de marcar como
  conocida solo la que se haya visto en una máquina.
- Las métricas de las rutas.

## No tocar sin revisar
- `protocolo.rs` (formas, operaciones, motivos): ver la zona protegida.
- `servicio.rs#grupo_seguro`: ver la zona protegida.
- `rtl8168.rs#anillos`: ver la zona protegida.
- `pila.rs#dhcp`: ver la zona protegida.

## Dónde tener más cuidado
- **El manejador no se ha probado todavía en la máquina real.** Se escribió
  con la hoja pública y el comportamiento conocido del chip, y no se puede
  comprobar sin arrancar desde USB. La máquina de César no tiene cable en la
  Ethernet: lo que sí se verá en la primera prueba es si arranca, qué versión
  lee y qué MAC; el envío y la recepción por el chip, la autonegociación y el
  DHCP por el cable no se han visto funcionar. La tabla de versiones salvo la
  RTL8168H viene de la hoja y del comportamiento conocido, sin confirmar.
- **El chip puede necesitar lo que no se hizo** (parches del PHY, ERI/OCP de
  la versión H). Si con cable no hay enlace o no pasan tramas, el `DETALLE`
  de la interfaz trae los registros y el diario completos para saber por qué.
- **Después de dormir o hibernar no se ha visto en la máquina real.** La
  comprobación de lo que el chip conserva usa lo que se le programó (anillos,
  `ChipCmd`, MAC, C+); si algún registro no se lee de vuelta igual, el chip se
  vuelve a tomar de más (la red cae unos segundos y vuelve a pedir DHCP), no de
  menos. La decodificación de memoria del chip tras restaurar una hibernación
  es del núcleo (`aparatos`); si no la deja puesta, el manejador lo dice con
  todo unos en `TxConfig`.
- **Un manejador que oye energía cuenta como receptor** del evento de botón
  de encendido: si `politica-energia` no corre, el botón ya no apaga en orden
  porque este proceso lo oye (ver [anfitrion](anfitrion.md)).
- **Un solo hilo.** El servicio atiende todo en un bucle: una petición lenta
  frena a las demás. El ping y el DHCP no bloquean: sus respuestas salen
  cuando llegan.
- **Seguridad del grupo.** La Ethernet comparte grupo de aislamiento con
  otras funciones en algunas máquinas (en la de César, con el SATA y el USB del
  chipset); el servicio la rechaza si el grupo tiene almacenamiento, pantalla
  o USB que maneja otro dueño. Lo que maneja el mismo proceso no cuenta: en el
  [anfitrion](anfitrion.md) con `disco` y `usb` el grupo tiene un solo dueño y
  la Ethernet se toma. Como programa propio, sin `VecinoPropio`, en esa
  máquina sigue rechazándola (y el administrador le daría `Ocupado` si `disco`
  o `usb` ya tienen su parte del grupo).
- **Los sockets ligados a una interfaz** pasan a no tener interfaz si se
  quita esa interfaz.
- **Direcciones propias a `127.x`** solo las contesta el ping local; no hay
  interfaz de bucle.
- **Un proveedor que vuelve rápido rechaza su MAC.** Si el celular se
  desconecta y se vuelve a conectar antes de que `red` vea el canal cerrado,
  el nuevo registro da `YaExiste` (MAC repetida); el proveedor RNDIS
  reintenta cada 500 ms. Una interfaz externa con otra MAC no tiene ese caso.
- **Una interfaz externa sin su proveedor atento.** Mientras el proveedor no
  lea su canal, las tramas que `red` le escribe se acumulan hasta llenar la
  cola y entonces se descartan y se cuentan; ninguna espera por ella.
- **Suscriptor lento.** Si su canal se llena, deja de estar suscrito sin
  aviso; tiene que volver a suscribirse y leer las interfaces.

## Pruebas
Sección «red en modo usuario» de `inicio` (declaración [inicio](inicio.md)).
Lanza el servicio con la conexión al administrador, y:
- muestra las interfaces y comprueba que, si el administrador lista la
  Ethernet Realtek, el servicio creó su interfaz con nombre e id únicos;
- muestra el `DETALLE` de la Ethernet integrada (chip, versión, MAC, modo de
  interrupción, enlace) y exige que el manejador haya arrancado y tenga MAC;
  sin cable dice «sin enlace»; con cable espera la dirección por DHCP y hace
  ping a la puerta de enlace;
- comprueba que el servicio está **suscrito a los eventos de energía**
  (`ENERGIA`: `suscrito` = 1) y muestra sus contadores; no duerme la máquina
  ni manda tramas;
- registra una **interfaz externa** y hace de la red de enfrente (servidor
  DHCP, puerta de enlace que contesta ARP y eco, par UDP), sin que nada salga
  a la red real: rechazos del registro (MAC repetida, MAC de grupo, MTU
  chico); DHCP completo con el DISCOVER y el REQUEST verificados y el ARP
  gratuito; la dirección, la máscara, la puerta, los DNS y el arrendamiento;
  rutas y DNS; ping a la puerta con ARP, sin ARP la segunda vez, una respuesta
  ajena que no cuenta, y un vecino que no contesta ARP (tres solicitudes y
  `ArpSinRespuesta`); eco recibido contestado y eco con suma mala ignorado;
  sockets UDP (envío con suma verificada, difusión, tamaño máximo, recepción
  con origen y destino, suma mala y puerto sin socket descartados, puerto
  ocupado, liberación al cerrar o soltar); dirección fija con rutas, DNS, ARP
  y ping local, y vuelta a DHCP; caída y regreso del enlace con sus avisos; y
  el retiro de la interfaz al cerrar su canal.

La sección «Red por el celular (RNDIS por USB)» de `inicio` usa este servicio
con el celular real: espera la interfaz externa `rndis` (MAC, MTU, enlace), le
pide `DHCP`, muestra dirección, máscara, puerta de enlace y DNS (con
`INTERFACES` y `DNS`) y hace `PING` a la puerta de enlace; si el celular no
está conectado, lo dice.

No toca ningún disco. Lo que no puede comprobar sin cable es el chip enviando
y recibiendo por el medio real; la prueba dice «sin enlace» en ese caso.
