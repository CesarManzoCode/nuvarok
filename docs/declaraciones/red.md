---
id: red
tipo: declaracion
capa: pieza
codigo: usuario/red
depende_de: [comun, biblioteca, administrador, controlador, catalogo, aparatos, programas, llamadas, archivos-cliente]
decisiones: [D-011, D-012, D-017, D-021, D-029, D-030, D-031, D-035, D-045, D-059, D-061]
errores: [E-045, E-046, E-055, E-056, E-057, E-058, E-085, E-086, E-125, E-126, E-127, E-128, E-129, E-130, E-136, E-138, E-139, E-202, E-212, E-288, E-420, E-430]
zonas_protegidas:
  - ruta: usuario/red/src/protocolo.rs#formas
    huella: ""
    motivo: "La forma en bytes de las peticiones, respuestas, cabeceras de trama y de datagrama, avisos e `InfoInterfaz` la comparten el servicio, su biblioteca cliente y los programas que le entregan interfaces (el manejador RNDIS del teléfono, la depuración por red). Los tamaños se comprueban al compilar; cambiar un campo o un número de operación o de motivo rompe a todos esos programas sin que el compilador lo note."
  - ruta: usuario/controlador/src/gestor.rs#grupo_seguro
    huella: ""
    motivo: "Decide si el servicio se atreve a pedir la Ethernet integrada: la rechaza si alguna función de su grupo de aislamiento es de almacenamiento, pantalla o USB que no maneja este mismo proceso (el anfitrión le dice cuáles maneja, `VecinoPropio`: un grupo con un solo dueño no cruza DMA entre dueños). El núcleo ve al servicio como dueño de todo lo que obtiene, así que esa regla solo la cumple este servicio; aflojarla pone en riesgo los discos y lo demás del grupo."
  - ruta: usuario/red/src/tcp/entrada.rs#validacion
    huella: ""
    motivo: "Decide qué segmento se acepta y cuál se ignora: la regla del RST exacto, el ACK de desafío, el SYN dentro de la ventana, el rango del ACK, PAWS y la ventana de recepción (RFC 5961, 7323). Aflojarla deja que quien adivine una secuencia reinicie o inyecte datos en una conexión; apretarla de más corta conexiones legítimas con pérdidas o reordenamiento."
  - ruta: usuario/red/src/tcp_servicio.rs#cookies
    huella: ""
    motivo: "Las cookies SYN (codificación del número de secuencia inicial, MAC con SipHash y secreto, periodo, escala de ventana en la marca de tiempo) y el reparto entre cola embrionaria y cookie. Un error deja el servicio sin defensa ante un SYN flood o acepta conexiones que nadie pidió."
  - ruta: usuario/red/src/protocolo.rs#tcp
    huella: ""
    motivo: "La forma en bytes de las operaciones 15 a 20, de `DireccionSocket`, `InfoTcp` y de la cabecera de mensajes de las conexiones TCP la comparten el servicio y todos los programas que usen TCP. Los tamaños se comprueban al compilar; cambiar un número de operación, de motivo o de tipo de mensaje rompe a todos sin que el compilador lo note."
  - ruta: usuario/red/src/nd6.rs#dad
    huella: ""
    motivo: "Decide cuándo una dirección IPv6 se puede usar: la prueba de dirección repetida (la sonda desde `::`, la espera, la sonda ajena por la misma dirección, el rehacer con otro contador y apagar IPv6 a la tercera) y el paso de en prueba a preferida. Aflojarla usa direcciones que ya son de otro nodo en el enlace; apretarla de más deja a la máquina sin IPv6 por una sola trama falsa."
  - ruta: usuario/red/src/pila.rs#dhcp
    huella: ""
    motivo: "El cliente DHCP decide cuándo se pierde y cuándo se pide la dirección (NAK, T1, T2, vencimiento, caída del enlace). Un error aquí deja la máquina sin dirección o con una que ya no es suya."
---

# red

Red en modo usuario (`usuario/red`, crate `red`, programa `red.elf` del
paquete de arranque). Hecha en modo usuario y sin código de Linux
([D-011](../decisiones/D-011.md), [D-021](../decisiones/D-021.md)): el núcleo
solo reparte procesador, memoria y aparatos; los controladores de Ethernet, la
pila IPv4 y el servicio viven en este programa. Investigación:
[I-028](../investigacion/externa/I-028.md).

Las Ethernet las manejan módulos de la familia `red`
([controlador](controlador.md)); el de la máquina de César (RTL8111H,
`10ec:8168`) es `ctl-red-rtl8168`.

Tiene cinco partes:
- la **pila IPv4** (`trama.rs` para los formatos, `pila.rs` para el
  comportamiento, `fragmentos.rs` para el reensamblado): ARP, IPv4 con
  fragmentos y descubrimiento del MTU, ICMP, UDP, DHCP, rutas, la interfaz de
  bucle local y las direcciones de DNS;
- la **pila IPv6** (`trama6.rs` para los formatos, `pila6.rs` para el
  comportamiento, `nd6.rs` para vecinos, SLAAC, DAD y MLD, `dhcp6_cliente.rs`
  para DHCPv6): comparte con IPv4 el bucle local, los sockets, los pings y el
  mismo TCP; `reenvio.rs` pasa paquetes entre interfaces, de las dos familias, si se
  enciende;
- el **TCP** (`tcp/`: el motor de una conexión, sin saber del servicio; y
  `tcp_servicio.rs`: la tabla de conexiones, las escuchas, las cookies y las
  operaciones de sockets), con `siphash.rs` para los números secretos;
- el **servicio** `red` (`servicio.rs`, `main.rs`): un canal por cliente, las
  interfaces, los sockets UDP y TCP y los avisos;
- la **biblioteca cliente** (`cliente.rs`, `protocolo.rs`, `dns.rs`), la que
  usan los demás programas, con el cliente DNS.

Las investigaciones: [I-028](../investigacion/externa/I-028.md) (Ethernet,
IPv4 mínimo, DHCP), [I-032](../investigacion/externa/I-032.md) (TCP, IPv4
completo, bucle local, DNS) e [I-038](../investigacion/externa/I-038.md) (IPv6,
y lo que TCP había dejado fuera).

## Qué hace y qué promete

### Arranque
Todo el servicio es la función de biblioteca `red::servir(canal,
administrador: Option<Canal>, catalogo: Option<Arc<catalogo::Cliente>>) -> i64` (`manejador.rs`): no vuelve mientras el
servicio viva y devuelve `-(Error)` si no puede arrancar. La llama `main.rs`
(el programa `red.elf`) o el [anfitrion](anfitrion.md), que la corre en un hilo
con `red::servir_en_anfitrion` cuando los aparatos de otro manejador comparten
grupo de aislamiento con la Ethernet ([E-045](../errores/E-045.md),
[E-046](../errores/E-046.md)); ésta recibe además `VecinoPropio`, un predicado
que dice qué funciones del grupo maneja el mismo proceso (ver
`gestor.rs#grupo_seguro` de [controlador](controlador.md)), y `conexiones_propias`: extremos de canal que el
anfitrión le da de otros manejadores de su proceso (`usb`), que atiende como
una conexión más (`servir` las deja vacías). Como programa propio, su mensaje inicial trae tres
manijas, todas `papel::CANAL`; el anfitrión le da lo mismo con otros medios:
- con nombre `red`: la primera conexión con el servicio (obligatoria; si
  falta, escribe qué faltó y termina con `-(NoEncontrado)`);
- con nombre `administrador`: una conexión con el
  [administrador de aparatos](administrador.md), por donde pide la Ethernet.
  Es opcional: sin ella el servicio corre sin Ethernet integrada (solo con
  interfaces externas);
- con nombre `catalogo`: una conexión con el [catálogo](catalogo.md), que dice qué
  módulo maneja cada aparato. Opcional, igual que la anterior.

De todo lo que sigue se ocupa el gestor común (`Gestor<Red>`, [controlador](controlador.md)).
Al arrancar se suscribe a los avisos del administrador, pide su lista y por cada
aparato al que el catálogo le da un módulo de la familia `red` crea una interfaz
integrada (`ethernet0`, `ethernet1`…, en el orden de la lista; todas las que haya, con
módulos iguales o distintos). La interfaz existe desde ese momento, sin enlace; el
módulo se carga y arranca en otro hilo, porque puede estar en una USB que todavía no
se lee, y al terminar toma la interfaz. Si algo falla queda creada, con el motivo
completo en su diario (`DETALLE`) y en la pantalla (D-035). Un aparato que aparece
después se agrega igual. Uno que desaparece se reintenta cada 2 segundos, hasta 30
veces, y de nuevo si el administrador avisa que volvió. Si el catálogo no contesta, se
le vuelve a preguntar cada 5 segundos.

### Interfaces
Cada interfaz tiene `id` (número que no se reutiliza), nombre, tipo, MAC, MTU,
estado del enlace (hay, velocidad, dúplex), configuración IP, estado DHCP,
contadores y un diario. Cuatro tipos (`protocolo::tipo_interfaz`):
- **Bucle local** (3): `lo`, siempre presente, la crea el servicio al arrancar
  (ver «Bucle local»).
- **Integrada** (1): una Ethernet de la máquina, con su módulo; `InfoInterfaz` dice cuál, sin `ctl-red-`.
- **Externa** (2): la entrega otro programa por un canal de tramas
  (`REGISTRAR`). Nombre pedido por quien la registra (`externa` si viene
  vacío; si el nombre ya existe se le agrega un número). Es el mecanismo del
  manejador RNDIS del teléfono Samsung (04e8:6864), que vive en
  `usuario/usb` (clase `rndis`, declaración [usb](usb.md)) y registra su
  interfaz con el nombre `rndis`, y sirve para cualquier otro medio.
- **Ofrecida** (4): la maneja otro servicio (el [wifi](wifi.md); sirve igual para
  Bluetooth PAN, módems y máquinas virtuales) y sus tramas pasan por anillos en
  memoria compartida (`OFRECER`, ver «Interfaz ofrecida por otro servicio»). `red` no
  sabe de qué medio se trata.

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
interfaz como en cualquier proveedor. Si el celular se desconecta o se apaga la
conexión compartida y vuelve, la interfaz es nueva (otro número) y el DHCP
empieza solo al subir el enlace. Con la Ethernet sin enlace, la ruta por omisión
es la de esta interfaz. `red` no sabe nada de RNDIS ni de USB.

### Interfaz ofrecida por otro servicio (`ofrecida.rs`)
Un solo mecanismo para cualquier medio que no maneje `red`. `OFRECER` lleva
`CuerpoOfrecer` (MAC, MTU de 576 a 9000, métrica, casillas, nombre, controlador y chip)
y devuelve dos manijas: la memoria de los anillos, que crea `red` (así el proveedor no
puede entregarle una que se encoja o que no se pueda leer), y un extremo de un par de
eventos. Un anillo en cada sentido, de 256 casillas si no se pide otra cantidad (potencia
de dos, hasta 4096); cada casilla lleva una trama Ethernet completa sin CRC.
- Solo se avisa (`USUARIO_0` en el extremo del otro) cuando el otro lado dijo que se iba
  a dormir: con tráfico continuo no hay ninguna llamada al núcleo por trama.
- Sin lugar, la trama no entra y quien la ponía lo sabe (`COLA_LLENA` en `red`,
  `FalloAnillo::Lleno` en el proveedor).
- El proveedor escribe en la misma memoria el enlace, la velocidad, el dúplex, la MAC y
  sus contadores de errores y pérdidas; cambiar la MAC hace caer y volver el enlace en la
  pila.
- Se quita cuando el proveedor suelta su extremo (o su proceso termina); si termina `red`,
  el proveedor ve `PAR_CERRADO` y la vuelve a ofrecer cuando pueda.
- Lo que se lee de la memoria compartida se comprueba y se copia antes de mirarlo; con
  índices o largos imposibles, `red` lo dice y quita la interfaz.

El proveedor se escribe con `Cliente::ofrecer(&Oferta)` → `InterfazOfrecida`: `eventos`
(para su puerto, por nivel, con `ofrecida::AVISO | PAR_CERRADO`), `entregar`, `sacar`,
`informar_enlace`, `cambiar_mac`, `contar`, `cerrada`.

`Cliente::atender_canal(&canal)` pide que `red` atienda como conexión un extremo que ya
está en uso del otro lado: así se une con `red` un proveedor que arrancó antes que ella.

### Protocolo del servicio (`red::protocolo`)
Por un canal, con `CanalLlamar` (la biblioteca pone el identificador de
transacción). Cada petición empieza con `Peticion` (16 bytes: `operacion`,
`interfaz`, `socket`, `valor`); cada respuesta con `Respuesta` (32 bytes:
`estado` = 0 o `-(Error)`, `motivo`, `total`, `cantidad`, `a`, `b`), seguida de
lo que devuelva la operación. El `motivo` (`protocolo::motivo`) dice más que el
`Error` del núcleo, que no se amplía: 1 `SIN_ENLACE`, 2 `SIN_DIRECCION`, 3
`SIN_RUTA`, 4 `ARP_SIN_RESPUESTA`, 5 `SIN_RESPUESTA`, 6 `PUERTO_OCUPADO`, 7
`SOCKET_INEXISTENTE`, 8 `INTERFAZ_INEXISTENTE`, 9 `DATAGRAMA_GRANDE`, 10
`INALCANZABLE`, 11 `COLA_LLENA`, 12 `FALLO_DE_ENVIO`, 13 `LIMITE`, 14
`CONEXION_RECHAZADA`, 15 `CONEXION_REINICIADA`, 16 `TIEMPO_AGOTADO`, 17
`CERRADA`, 18 `ESTADO_INVALIDO`, 19 `FAMILIA_NO_SOPORTADA`, 20 `SIN_PUERTOS`,
21 `PLAZO_VENCIDO`, 22 `PUERTO_INALCANZABLE`, 23 `SIN_IPV6`, 24
`FAMILIA_INCOMPATIBLE`, 25 `FALTA_AMBITO`, 26 `DHCP6_FALLO`. En el cliente salen
como `ErrorRed`.

| Operación | Petición | Respuesta |
|---|---|---|
| `INTERFACES` (1) | `valor` = primera | `total`, `cantidad` y hasta 64 `InfoInterfaz` (176 bytes) |
| `REGISTRAR` (2) | `CuerpoRegistrar` + manija de canal | `a` = id de la interfaz |
| `ABRIR_UDP` (3) | `interfaz` (0 o la que liga), `valor` = puerto (0 = uno libre) | `a` = id del socket, `b` = puerto; el canal del socket (movido) |
| `ENVIAR_UDP` (4) | `socket` + `CuerpoEnviar` + carga | vacía; el resultado del envío |
| `CERRAR_UDP` (5) | `socket` | vacía |
| `PING` (6) | `CuerpoPing` | cuando llega el eco o vence el plazo: `a` = ns de ida y vuelta, `b` = TTL \| bytes << 16 |
| `CONECTAR` (7) | manija de canal, `valor` = 0 o una marca | vacía; ese canal queda como otra conexión; las que salen de una marcada heredan la marca |
| `DHCP` (8) | `interfaz` | vacía; descarta la dirección y la pide por DHCP |
| `FIJAR` (9) | `interfaz` + `CuerpoFijar` | vacía; dirección fija (deja el DHCP); todo en 0 la quita y vuelve a DHCP |
| `RUTAS` (10) | — | `EntradaRuta` (24 bytes) por ruta |
| `DNS` (11) | — | `EntradaDns` (8 bytes) por servidor, en el orden en que se consultan |
| `SUSCRIBIR` (12) | manija de canal | vacía; desde entonces un `EventoRed` (16 bytes) por mensaje |
| `DETALLE` (13) | `interfaz` | texto UTF-8: chip, versión, registros, anillos, interrupción, contadores y el diario del arranque |
| `ENERGIA` (14) | — | los 40 bytes de `biblioteca::energia::InformeEnergia`: si el servicio oye los eventos de energía y cuántas veces los recibió y volvió a tomar la Ethernet |
| `ESCUCHAR_TCP` (15) | `CuerpoEscucharTcp` (dirección, cola, opciones) | `a` = id de la escucha, `b` = puerto; el canal de avisos (movido) |
| `ACEPTAR_TCP` (16) | `socket` = escucha, `valor` = plazo en ns (0 = no espera) | **diferida**: cuando hay una conexión lista o vence el plazo. `InfoConexionTcp` y el canal de datos de la conexión (movido) |
| `CONECTAR_TCP` (17) | `CuerpoConectarTcp` (destino, origen opcional, opciones, plazo) | **diferida**: al llegar a ESTABLECIDA o al fallar. `InfoConexionTcp` y el canal de datos |
| `ESTADO_TCP` (18) | `socket` | `InfoTcp` (144 bytes): estado, opciones, MSS, ventana de congestión, RTT, RTO, ventanas, colas y contadores |
| `OPCION_TCP` (19) | `socket` + `CuerpoOpcionTcp` | vacía; sin retraso, keepalive, tamaño de los búferes |
| `CERRAR_TCP` (20) | `socket` | vacía; cierre ordenado (se cierra al vaciar lo que falta por enviar) |
| `ABRIR_UDP_IP` (21) | `interfaz`, `valor` = puerto, `CuerpoAbrirUdp` (familia 0, 4 o 6) | como `ABRIR_UDP`; el canal habla con `CabeceraDatagramaIp` (56 bytes: dirección de 16 bytes, ámbito, familia) |
| `PING_IP` (22) | `CuerpoPingIp` (destino de cualquier familia, ámbito) | como `PING`, con el límite de saltos y el origen de la respuesta (`DireccionSocket`) |
| `DIRECCIONES6` (23) | `interfaz` (0 = todas) | `EntradaDireccion6` por dirección: origen, estado, largo, vidas restantes |
| `RUTAS6` (24) | — | `EntradaRuta6` por ruta, la más específica primero |
| `DNS_IP` (25) | — | `EntradaDnsIp` por servidor de las dos familias, en el orden en que se consultan (DHCP, DHCPv6, anuncios de router); un renglón por servidor: la misma dirección sabida por dos interfaces sale una vez, con la interfaz por la que se supo primero en ese orden |
| `CONFIG6` (26) | `interfaz` + `CuerpoConfig6` | vacía; apagar o encender IPv6, privacidad, dirección manual, puerta, reiniciar o forzar DHCPv6 (`accion_config6`) |
| `CACHE_DNS_BUSCAR` (27) | `valor` = tipo de registro + nombre | `cantidad` 1 o 0; vida que le queda y lo guardado |
| `CACHE_DNS_GUARDAR` (28) | `valor` = tipo + `CuerpoCacheDns` + nombre y valor | vacía; vida 0 borra la entrada |
| `CACHE_DNS_LIMPIAR` (29) | — | vacía |
| `ORDENAR_DIRECCIONES` (30) | `valor` = cuántas + `DireccionSocket` candidatas | `EntradaOrden` por candidata que tiene cómo salir, en el orden de RFC 6724, con el origen que se usaría |
| `DOMINIOS` (31) | — | `EntradaDominio` (272 bytes: nombre, interfaz, vigencia, origen) por dominio de la lista de búsqueda, en el orden en que se prueban; el origen (`origen_dominio`) es DHCP de IPv4 (1), anuncio de router (2) o DHCPv6 (3) |
| `PREFIJOS6` (32) | `interfaz` (0 = todas) | `EntradaPrefijo6` (36 bytes) por prefijo que DHCPv6 delegó, con lo que le queda de preferido y de válido |
| `REENVIO` (33) | `valor` 0 consulta, 1 fija (`CuerpoReenvio`: IPv4 e IPv6, 1 o 0) | `InfoReenvio` (40 bytes): lo que está encendido y cuántos paquetes se reenviaron y se descartaron por familia. **Fijar solo lo puede la conexión con la que arrancó el servicio**; otra recibe `SinDerechos` |
| `SECRETO6` (34) | `valor` 0 pide, 1 entrega (`CuerpoSecreto6`, 16 bytes) | `CuerpoSecreto6` con el secreto que queda; `a` = 1 si se lo entregó quien arrancó el servicio y no lo generó él. **Solo la conexión con la que arrancó el servicio**; otra recibe `SinDerechos` |
| `SERVIDORES_NTP` (35) | — | `EntradaDns` (dirección e interfaz) por servidor NTP que dio DHCP, sin repetir |
| `ABRIR_UDP_EN` (37) | `interfaz` + `CuerpoLigarUdp` (dirección, puerto y familia; `UDP_REUSAR`) | como `ABRIR_UDP_IP`, ligado a esa dirección |
| `GRUPO_UDP` (38) | `socket`, `interfaz`, `valor` 1 entra o 0 sale + `DireccionSocket` del grupo | vacía; entrar dos veces da `YaExiste`, salir sin estar `NoEncontrado` |
| `VECINOS` (39) | — | `EntradaVecino` (32 bytes) por vecino ARP o NDP: dirección, MAC, interfaz y estado |
| `OFRECER` (40) | `CuerpoOfrecer` (80 bytes) | `a` = id de la interfaz, `b` = casillas; la memoria de los anillos y un extremo del par de eventos (movidos) |
| `COMPARTIR` (41) | `interfaz`, `valor` 1 o 0 | `a` = su dirección. Solo una interfaz ofrecida, y solo quien la ofreció o quien arrancó el servicio |
| `FIJAR_DNS` (42) | `interfaz` + `CuerpoFijar` (solo `dns`; en 0, los de la red) | vacía |
| `REVOCAR` (43) | `valor` = una marca | vacía; cierra las conexiones con esa marca (2026-12-27, escrito, sin compilar ni probar). Una conexión marcada no puede pedirlo. Lo usa [sistema](sistema.md) al bajarse el super sudo; los sockets ya abiertos siguen |

Avisos (`protocolo::evento`): 1 `INTERFAZ_NUEVA` (`valor` = tipo), 2
`INTERFAZ_QUITADA`, 3 `ENLACE` (`valor` 1 o 0), 4 `DIRECCION` (`valor` = la
dirección como u32 en orden de red, 0 si se perdió), 5 `DIRECCION6` (cambió la
lista de direcciones IPv6 de la interfaz: `valor` = cuántas direcciones usables quedan). Un suscriptor que no
recibe un aviso (cola llena o canal cerrado) deja de estar suscrito.

El cliente (`red::Cliente`) envuelve las operaciones: `interfaces`,
`interfaz(nombre)`, `detalle`, `energia`, `registrar_externa`, `abrir_udp`, `enviar_udp`,
`cerrar_udp`, `ping`, `dhcp`, `fijar`, `quitar_fija`, `rutas`, `dns`,
`suscribir` → `Suscripcion` (`esperar(plazo)`), `conectar` y `conectar_canal`, las
de TCP (ver «Sockets TCP») y las de IPv6: `abrir_udp_ip` → `SocketIp`, `ping_ip`,
`direcciones6`, `rutas6`, `dns_ip`, `config6` con `reiniciar6`, `activar6`,
`privacidad6`, `fijar_direccion6`, `quitar_direccion6`, `fijar_puerta6`,
`forzar_dhcp6`, `pedir_prefijo6` y `rapid_commit6`, `dominios`, `prefijos6`,
`reenvio` y `fijar_reenvio`, `secreto6` y `fijar_secreto6`, `ordenar_direcciones` y
`cache_dns_buscar`, `cache_dns_guardar` y `cache_dns_limpiar`. `DirSocket` (IP de cualquier familia, puerto y ámbito) es la
dirección que usan todas. También `abrir_udp_en`, `grupo_udp`, `vecinos`,
`cerrar_udp_ip`, `soltar_escucha` y `Diferidas` (conectar TCP y hacer ping sin
esperar: cada petición lleva una etiqueta por un canal propio y `recoger` entrega
las respuestas que llegaron, con su conexión o su eco). Espera cada respuesta hasta 5 segundos (más el
plazo de un ping, de un `aceptar` o de un `conectar_tcp`).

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

La carga mide a lo más `MAX_CARGA_UDP_FRAGMENTADA` = 65507 bytes: lo que pasa
de `MAX_CARGA_UDP` = 1472 (lo que cabe en una trama de 1500) sale fragmentado
y se reensambla al recibir (ver «IPv4»); más de eso da `DatagramaGrande`
([E-058](../errores/E-058.md)). El puerto 0 pide uno **al azar** entre 49152 y
65535 (RFC 6056). Un
puerto, un socket: abrirlo dos veces da `PuertoOcupado`. Soltar el `Socket` o
cerrar su canal lo cierra; `Cliente::cerrar_udp` lo cierra y espera a que el
puerto quede libre. Un socket sin interfaz (0) recibe de cualquiera; con una,
solo de esa. El socket se ve `LEGIBLE` cuando tiene un datagrama, así que se
puede esperar junto con otras cosas en un puerto de comunicación. Funciones:
`Socket::enviar_a`, `enviar_por`, `recibir(plazo)`, `leer`; y la síncrona
`Cliente::enviar_udp`, que devuelve el resultado del envío al momento.
Un datagrama que no cabe en la cola del canal se pierde (como en UDP) y se
cuenta en las estadísticas de la interfaz.

**Las dos familias.** `abrir_udp_ip(puerto, interfaz, familia)` abre un socket de
IPv4 (4), de IPv6 (6) o de las dos (0) y da un `SocketIp`: sus mensajes llevan
`CabeceraDatagramaIp` con la dirección en 16 bytes, el ámbito (la interfaz si la
dirección es de enlace local) y la familia. Un socket de una familia que envía a
la otra recibe `FamiliaIncompatible`; uno de las dos recibe de las dos. Un puerto
puede estar abierto a la vez en IPv4 y en IPv6, pero uno de las dos familias
choca con los dos (`PuertoOcupado`). `SocketIp::enviar_desde(interfaz, destino,
origen, datos)` fija el origen (una dirección que no es de la máquina da
`SinDireccion`). **ICMP «puerto inalcanzable» recibido**: un socket guarda los
últimos 8 destinos a los que envió y entrega `PuertoInalcanzable` en su siguiente
`recibir` solo si el aviso cita un datagrama que envió (uno inventado no cuenta);
«red inalcanzable» llega como `Inalcanzable`.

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
  elige la ruta de máscara más larga y, a igual máscara, la de menor métrica. `METRICA`
  cambia la de una interfaz, para las dos familias; con 0 vuelve a la de su tipo ([E-202](../errores/E-202.md)).
- **DNS.** Los de las interfaces con dirección, ordenados por la métrica de su
  ruta por defecto (los de la mejor primero), sin repetir.
- **ARP.** Responde las solicitudes de su dirección; aprende solo de quien le
  habla a él o de quien ya conocía o esperaba (una tabla que cualquiera llena
  no sirve); vigencia de 300 s, 64 entradas por interfaz. Para enviar a un
  vecino que no conoce, deja el paquete esperando y pregunta: hasta 3
  solicitudes, una por segundo; si nadie contesta, avisa `ARP_SIN_RESPUESTA` a
  quien esperaba. Al tener dirección, anuncia con un ARP gratuito.
- **IPv4.** Envía cabecera de 20 bytes sin opciones, TTL 64, con el
  identificador de inicio aleatorio y paso aleatorio de 1 a 4. Recibe solo lo de su
  dirección, la difusión limitada y la dirigida y todo 127/8 si llega por el
  bucle, con la suma bien; ignora las opciones y descarta los paquetes con ruta
  de origen o con origen de difusión, de multidifusión o 127/8 desde una
  interfaz que no es el bucle.
  - **Fragmentar al enviar** lo que no cabe en el MTU de la ruta (UDP, ICMP:
    también el eco de un ping y la respuesta a un eco que llegó fragmentado);
    TCP lleva «no fragmentar» y sigue el MTU del camino. Por eso el ping acepta
    hasta `MAX_CARGA_UDP_FRAGMENTADA` bytes en las dos familias, no lo que cabe
    en una trama ([E-129](../errores/E-129.md)).
  - **Difusión limitada** (255.255.255.255): no tiene ruta; sale por la
    interfaz forzada si se dijo y, si no, por la de la mejor ruta por defecto o,
    a falta de ella, por la primera con medio, enlace y dirección. El bucle
    local nunca se elige solo: no es un medio ([E-125](../errores/E-125.md)).
  - **Reensamblar** (`fragmentos.rs`): cuatro datos por datagrama (origen,
    destino, protocolo, identificador); a lo más 32 datagramas en curso, 8 por
    origen, 256 fragmentos por datagrama y 512 KiB en total, 30 s de vida; un
    fragmento que solapa a otro con contenido distinto invalida el datagrama
    entero; el duplicado idéntico no suma. Los fragmentos que no caben por esos
    límites se descartan y se cuentan.
  - **MTU del camino** (RFC 1191): un ICMP «fragmentación necesaria» (tipo 3,
    código 4) baja el MTU de ese destino (caché de 64 entradas, 10 min, mínimo
    576; si el router no da MTU, se baja por la tabla de mesetas). Si cita un
    segmento TCP, el aviso solo se acepta con una secuencia que esté en vuelo
    (RFC 5927); la conexión recorta su MSS y retransmite.
- **ICMP.** Contesta las solicitudes de eco; entrega las respuestas de eco al
  ping que las espera (identificador, secuencia y origen deben coincidir; una
  respuesta ajena no cuenta); un «destino inalcanzable» se lo dice al ping, al
  socket UDP o a la conexión TCP que lo causó. Un datagrama UDP a un puerto sin
  socket recibe «puerto inalcanzable» (tipo 3, código 3), con límite de
  frecuencia (100 por segundo, ráfaga de 50), nunca si iba a difusión o
  multidifusión y también por el bucle local. Un ping a una dirección propia
  o a `127.x.x.x` viaja por el bucle (se contesta sin sacar nada por ninguna
  interfaz).
- **UDP.** Suma con pseudocabecera al enviar y al recibir (la suma mala se
  descarta); entrega al socket que tenga el puerto.
- **DHCP** (cliente). DISCOVER, OFFER, REQUEST, ACK con las opciones 53, 1, 3,
  6, 42, 50, 51, 54, 56, 58 y 59 (el REQUEST agrega 61, 55 y 12 «nuvarok»).
  Los servidores NTP (opción 42) se piden en la 55 y salen en `SERVIDORES_NTP`.
  Reintenta el DISCOVER con 4, 8, 16, 32 y 64 s; el REQUEST hasta 4 veces antes
  de volver a buscar. Con la dirección puesta guarda T1 y T2 (por omisión la
  mitad y siete octavos del arrendamiento): en T1 renueva por unicast con quien
  la dio, en T2 pide por difusión a cualquiera; un NAK o el vencimiento
  descartan la dirección y reinician. Arrendamiento infinito si el servidor
  manda `0xffffffff`. Si cae el enlace, la dirección de DHCP se pierde (la fija
  se queda) y al volver el enlace se vuelve a pedir.

### IPv6 (`trama6.rs`, `pila6.rs`, `nd6.rs`, `dhcp6_cliente.rs`)
Qué hace cada cosa y por qué, con los RFC, en [I-038](../investigacion/externa/I-038.md);
aquí, lo que promete:
- **Direcciones** por interfaz, cada una con su origen (enlace local, SLAAC,
  temporal, DHCPv6, manual) y su estado (en prueba, preferida, deprecada). Solo se
  usan las que pasaron la prueba de duplicado (DAD, una sonda tras un retardo de
  hasta 1 s) y solo la preferida se elige para lo nuevo. La de enlace local
  (`fe80::/64`) sale de un identificador opaco y estable (RFC 7217), **no** de
  la MAC; una repetida se rehace con otro contador hasta 3 veces y, si sigue
  repetida, IPv6 se apaga en esa interfaz y el `DETALLE` lo dice (D-035). El
  secreto de esos identificadores lo genera el servicio en cada arranque, pero
  quien lo arranca puede pedirlo (`SECRETO6`) para guardarlo donde quiera y
  entregarlo (`fijar_secreto6`) en el arranque siguiente: con el mismo secreto
  salen las mismas direcciones y con otro, otras (al entregar uno distinto las
  direcciones de enlace local y SLAAC se rehacen con su DAD). `red` no depende
  de ningún disco para eso.
- **SLAAC y temporales** (RFC 4862, 8981): del anuncio de router salen el prefijo,
  el límite de saltos, el MTU, las rutas (RFC 4191) y los servidores DNS
  (RDNSS) y la lista de búsqueda de dominios (DNSSL, RFC 8106; una vigencia 0 la
  quita); un anuncio que no viene de una dirección de enlace local
  con límite 255 se ignora, y uno con vida menor a 2 horas no acorta una
  dirección existente. Con la privacidad encendida (por omisión) cada
  prefijo tiene también una dirección temporal, y es la que se elige de origen.
- **DHCPv6** (RFC 8415): solo si el anuncio dice M u O, si se fuerza con
  `forzar_dhcp6` o si se pide un prefijo: `SOLICIT`, `ADVERTISE`, `REQUEST`, `REPLY`;
  renueva en T1, reenlaza en T2; `DECLINE` si la dirección salió repetida.
  **Confirmación rápida** (Rapid Commit, opción 14): el `SOLICIT` la ofrece por
  omisión (`rapid_commit6` la apaga) y un `REPLY` que la lleva es el arrendamiento.
  **Delegación de prefijos** (IA_PD): `pedir_prefijo6` la agrega al `SOLICIT`, al
  `REQUEST`, a las renovaciones y al `RELEASE`; los prefijos salen en `PREFIJOS6` con sus
  vidas y esta pieza **no los reparte** a otras redes (quien configure las interfaces
  de abajo los toma de la lista). **Dominios de búsqueda** (opción 24) en `DOMINIOS`.
  **`RELEASE` con reintentos** (4, con esperas de 1, 2 y 4 s) al apagar IPv6, al
  quitar el prefijo o al cambiar el secreto: las direcciones salen de la interfaz al
  instante y el `RELEASE` sigue aparte hasta que el servidor contesta o se acaban
  los intentos (oye el `REPLY` en la dirección que usó aunque IPv6 ya esté apagado); un
  enlace que cae lo abandona.
- **Vecinos** (NDP, RFC 4861): caché con los estados del RFC, hasta 3 solicitudes
  por vecino antes de `ArpSinRespuesta`, una cola de 8 paquetes por vecino,
  64 vecinos, redirecciones solo del primer salto actual y con objetivo igual al
  destino (está en el enlace) o de enlace local (otro router); un objetivo global
  distinto del destino se descarta (RFC 4861 8.1, [E-128](../errores/E-128.md)).
- **Multidifusión** (MLDv2, RFC 3810): informa cada grupo unido salvo `ff02::1`
  con alerta de router y límite de saltos 1, contesta las consultas y sale de un
  grupo con su aviso. El RTL8168 acepta multidifusión (`AcceptMulticast` y
  `MAR` abiertos).
- **ICMPv6** (RFC 4443): eco, destino inalcanzable (incluido el puerto, que se
  entrega al socket UDP o a la conexión TCP si cita algo que se envió),
  «paquete demasiado grande» (MTU del camino por destino, nunca menos de 1280),
  tiempo excedido, problema de parámetro con puntero; límite de frecuencia y
  nunca un error como respuesta a un error.
- **Cabeceras de extensión y fragmentos** (RFC 8200): salto a salto, destino,
  fragmento; la de enrutamiento no se atiende; una opción o un protocolo
  desconocido da «problema de parámetro» según sus dos bits. Fragmenta solo en
  origen y reensambla con los límites de `fragmentos.rs`.
- **Rutas**: por interfaz, las del prefijo, las de los anuncios y la de cada router
  por defecto (la más específica primero); `::1` por el bucle.
- **Origen y destino** (RFC 6724): `ORDENAR_DIRECCIONES` ordena las candidatas de un
  nombre (IPv6 global antes que IPv4, quita las que no tienen cómo salir) y dice
  con qué origen saldría cada una. Una dirección de enlace local solo sale con su
  ámbito, y con él va **antes** que una global de la misma precedencia (regla 8:
  el ámbito menor primero).
- **Pruebas de la dirección propia al apagar el enlace**: sin enlace se pierden
  las direcciones aprendidas, las rutas y los vecinos; vuelve la misma dirección
  de enlace local (con su DAD) y se piden anuncios otra vez.

### Reenvío entre interfaces (`reenvio.rs`)
**Apagado por omisión**: un paquete que no va a una dirección propia se descarta,
como en cualquier máquina que no es un router. Solo la conexión con la que arrancó
el servicio lo enciende (`fijar_reenvio(ipv4, ipv6)`, cada familia por separado) y
`reenvio()` cuenta lo reenviado y lo descartado (también sale en el `DETALLE` general).
Encendido:
- **IPv4** (RFC 1812): lo que va a una dirección propia de otra interfaz se entrega aquí;
  se descarta sin decir nada lo de origen `0.0.0.0` o de multidifusión, destino de
  multidifusión, clase E o difusión (limitada y dirigida); TTL 1 da «tiempo excedido»
  (11, 0), sin ruta «red inalcanzable» (3, 0); por la misma interfaz por la que
  llegó se descarta (no manda redirecciones); baja el TTL y rehace la suma de la
  cabecera, y si no cabe en el MTU de la salida contesta «fragmentación necesaria»
  (3, 4, con el MTU) cuando hay «no fragmentar» y, si no, parte el paquete en
  fragmentos (sin opciones, con la misma identificación y tipo de servicio). Los
  errores salen limitados, solo por el primer fragmento y nunca por otro error.
- **IPv6** (RFC 8200, 4443, 8201): lo que va a una dirección propia de otra interfaz se
  entrega aquí; no reenvía multidifusión ni destinos de enlace local; un origen de
  enlace local da «destino inalcanzable» código 2; límite de saltos 1, «tiempo
  excedido»; sin ruta, «destino inalcanzable»; por la misma interfaz, se descarta; si
  no cabe en el MTU de la salida, «paquete demasiado grande» con el MTU (un router no
  fragmenta); baja el límite de saltos y no toca nada más. De las cabeceras de
  extensión solo mira la de salto a salto.
- No manda redirecciones, no reenvía multidifusión, no traduce direcciones (de eso se
  ocupa «Conexión compartida») y no anuncia routers.

### Conexión compartida (`compartir.rs`)
Apagada salvo en las interfaces que se comparten con `COMPARTIR` (hoy, el punto de acceso de
[wifi](wifi.md)); no necesita el reenvío encendido. La interfaz queda con 10.42.N.1/24, que
ni `FIJAR` ni `DHCP` pueden cambiar mientras se comparte.
- **Servidor DHCP** (RFC 2131): reparte .10 a .250 con máscara, puerta y los DNS que la
  máquina esté usando; una hora de arrendamiento, o dos minutos si todavía no hay DNS.
- **Traducción** (NAT de IPv4 con puertos): puertos externos 32768 a 49151, mapeo
  independiente del destino y vuelta solo desde el destino y puerto usados; UDP 300 s, TCP
  7440 s con respuesta y 240 s sin ella o al cerrar, eco 60 s; hasta 8192 flujos y 2048 por
  vecino. Traduce los errores ICMP, parte o avisa según «no fragmentar» y no deja entrar
  nada que no sea la vuelta de un flujo.
- El estado muere con la interfaz. Fuentes y lo que no cumple:
  [I-119](../investigacion/externa/I-119.md).

### Bucle local
`lo` (tipo 3): 127.0.0.1/8 y `::1/128`, MTU 16384, enlace siempre arriba, configuración
fija (ni DHCP ni dirección fija: `NoSoportado`), ruta 127.0.0.0/8 con métrica
0. Toda la 127/8 es del propio equipo, y también lo es **toda dirección propia**
de cualquier interfaz: un paquete a una de ellas no sale por ninguna interfaz
real, se pone en la cola del bucle y vuelve a la pila como si hubiera llegado,
con el origen igual al destino. Sirve para TCP, UDP e ICMP, con fragmentación
según su MTU (`::1` igual, con su MTU de IPv6). La cola tiene un tope (8192 paquetes y 32 MiB) y el servicio saca
256 por vuelta de su bucle para atender a los demás; sin tráfico no consume
nada.

### TCP (`tcp/`, `tcp_servicio.rs`)
Cada conexión es un `Tcb` (`tcp/mod.rs`): un motor puro, sin saber del
servicio ni del reloj (se le da la hora). Se le pide con `salida` lo que
quiere enviar, se le entrega con `entrada` un segmento y con `vencimientos` el
tiempo que pasó, y se le dan y piden datos con `escribir`, `ver`, `consumir`,
`cerrar_escritura`, `abortar`. Las direcciones son `DirIp` (V4 o V6): **el mismo
motor sirve a las dos familias**; solo cambian la pseudocabecera de la suma, el
largo de la cabecera IP (20 o 40 bytes, que descuentan del MSS), la ruta y la
elección del origen, que son del servicio. Un puerto que escucha puede ser de
IPv4, de IPv6 o de las dos; una dirección `::ffff:a.b.c.d` es IPv4. Investigación y RFC en
[I-032](../investigacion/externa/I-032.md); aquí, lo que promete:

- **Máquina de estados** completa (RFC 9293): apertura activa y pasiva,
  apertura simultánea, cierre de los dos lados y simultáneo, cierre a medias
  (`cerrar_escritura`, `cerrar_lectura`), TIME_WAIT de 60 s (un SYN con secuencia
  mayor lo reabre), RST. Un cierre completo con datos sin leer manda RST.
- **Números secretos.** El número de secuencia inicial es el de RFC 6528
  (reloj + SipHash-2-4 de la tupla con un secreto del azar del núcleo); los
  puertos efímeros, de las marcas de tiempo y de las cookies, también del azar.
- **Opciones**: MSS (el del MTU del **enlace** propio menos las cabeceras: es lo que se
  puede recibir y no depende del MTU aprendido del camino, [E-139](../errores/E-139.md)), escala de ventana,
  SACK, marcas de tiempo; todas se negocian en el SYN.
- **Pérdida**: RTO de RFC 6298 (200 ms a 60 s) con retroceso y algoritmo de
  Karn (sin marcas de tiempo; con ellas se mide siempre), retransmisión
  rápida con tres ACK duplicados, transmisión limitada, recuperación con SACK
  (marcador de RFC 6675, D-SACK) y PRR (RFC 6937), NewReno si el otro lado no
  tiene SACK, y reinicio de la ventana tras inactividad (RFC 7661). Reintentos:
  6 el SYN, 5 el SYN-ACK, 12 los datos; después la conexión da `TiempoAgotado`.
- **Pérdida por tiempo: RACK y TLP** (RFC 8985, `tcp/rack.rs`, `tcp/registro.rs`):
  cada segmento en vuelo tiene su instante de envío y sus marcas (retransmitido,
  sacado, perdido). RACK da por perdido un segmento cuando otro enviado después
  ya fue confirmado y pasó `RTT + ventana de reordenamiento` (un cuarto del
  RTT mínimo, que crece con D-SACK); también detecta que una **retransmisión**
  se perdió. La sonda de cola (TLP) sale a los `2·SRTT` (más 200 ms con un solo
  segmento, 10 ms con más) sin ACK, antes que el RTO, con datos nuevos o con el
  último segmento; una sola por cola.
- **ECN** (RFC 3168, `tcp/ecn.rs`): se pide con la opción `ECN` de la conexión
  (apagado por omisión). El primer SYN lleva ECE y CWR (los reintentos no); los
  datos nuevos salen con ECT(0) en la cabecera IP (en el byte de tipo de servicio
  o de clase de tráfico); un CE recibido hace que los ACK lleven ECE hasta ver
  CWR; un ECE reduce la ventana una vez por ventana. Ni el SYN, ni los ACK puros,
  ni las retransmisiones, ni las sondas llevan ECT.
- **Sondeo del MTU sin ICMP** (PLPMTUD, RFC 4821 y 8899, `tcp/sondeo_mtu.rs`):
  dos RTO seguidos con un segmento grande bajan el MTU al piso (1064 en IPv4,
  1280 en IPv6); una búsqueda por bisección sube el MTU con sondas cuya pérdida
  no cuenta como congestión; se repite cada 10 minutos. Las sondas pasan a propósito
  el MTU aprendido, así que a un paquete con «no fragmentar» la pila solo lo limita por
  el MTU del enlace ([E-136](../errores/E-136.md)). Se apaga con la opción
  `SIN_SONDEO_MTU`. Lo que aprende se recuerda por destino con la misma vigencia que
  el MTU aprendido por ICMP. Un MTU ya aprendido es el techo de la búsqueda de
  las conexiones nuevas a ese destino hasta que venza.
- **Control de congestión: CUBIC** (RFC 9438) con **HyStart++** (RFC 9406) y
  ventana inicial de 10 segmentos (RFC 6928, [E-057](../errores/E-057.md)).
  Se tomó CUBIC porque es el de Linux, macOS y Windows, así que se comporta bien
  frente a los demás flujos de internet y rinde en redes de producto
  ancho-de-banda × retardo grande, donde Reno se queda corto; BBR exige pacing
  fino y un modelo que esta pila todavía no tiene. Todo el cálculo es de enteros
  ([E-056](../errores/E-056.md)).
- **Control de flujo**: ventana anunciada = espacio libre del búfer de
  recepción (con escala), sin síndrome de la ventana tonta en los dos lados;
  **ventana cero** con sondeo (un ACK de secuencia `snd_una − 1`) y retroceso
  exponencial; **Nagle** (se quita con `sin_retraso`); **ACK retrasado** de 40 ms
  (enseguida si está fuera de orden, si llena un hueco o es uno de los
  primeros 16 segmentos); **keepalive** apagado por omisión, con los valores de
  Linux (2 h, 75 s, 9 sondas) al activarlo o los que se den.
- **Búferes**: por omisión y por conexión, 256 KiB de envío y 1 MiB de
  recepción (desde el 2026-12-23: la ventana anunciada limita la descarga a
  ventana por ida y vuelta, y por una red de celular 256 KiB se quedaban
  cortos; la escala que se anuncia es 5); mínimo 64 KiB y máximo 4 MiB. Un
  búfer que se vacía conserva hasta 64 KiB reservados.
- **Defensas** (`tcp/entrada.rs#validacion`, RFC 5961, 1337, 7323): el RST solo
  reinicia con la secuencia exacta; dentro de la ventana pero distinta da un
  ACK de desafío (con tope de tasa); un SYN en una conexión establecida da el
  mismo ACK de desafío; un ACK fuera de rango se ignora o pide ACK; los datos
  fuera de la ventana se descartan con ACK; PAWS; un RST no mata a una conexión
  en TIME_WAIT.
- **Escuchas** (`tcp_servicio.rs`): cola de conexiones listas (128 por omisión,
  hasta 1024). Hasta 64 embrionarias por escucha; pasadas, el SYN se contesta
  con **cookie SYN** sin guardar nada (el número de secuencia lleva periodo de
  64 s, el índice del MSS, SACK y un MAC; la escala de ventana viaja en los
  bits bajos de la marca de tiempo, así que **solo se acepta una cookie si el
  otro lado ofrece marcas de tiempo**). Si la cola de listas está llena, el
  SYN se descarta. Un ACK que no corresponde a nada recibe RST.
  Tabla de 256 sockets en total y 256 TIME_WAIT.
- **Rechazo**: un SYN a un puerto sin escucha recibe RST; el que conecta recibe
  `ConexionRechazada`.

**Ligado, multidifusión y vida.** `abrir_udp_en` liga a una dirección propia, de
difusión o de grupo (o a ninguna) y con `UDP_REUSAR` comparte el puerto con los
que también lo pidieron; el datagrama va primero al socket de su dirección
exacta, y la difusión y la multidifusión a todos los del puerto. `grupo_udp`
une el socket a un grupo (hasta 32 por socket); la interfaz lo anuncia con IGMPv2
o MLD y solo recibe `224.0.0.1` y los grupos unidos. En `CabeceraDatagramaIp`,
`valor` al enviar son 8 bits de TTL o límite de saltos (0 = el normal) y el bit
`SIN_BUCLE` (no entregar aquí la multidifusión propia); al recibir, el TTL con
que llegó. Hay hasta 1024 sockets y 256 pings a la vez en todo el servicio.

### Sockets TCP (protocolo y cliente)
- **`escuchar_tcp(dirección, cola, opciones) → EscuchaTcp`**: devuelve un
  canal de avisos; cada conexión lista deja un mensaje (`tipo_tcp::ENTRANTE`).
  `esperar_aviso(plazo)` lo espera; `Cliente::aceptar(&escucha, plazo)` pide
  la conexión (plazo 0: no espera) y devuelve una `ConexionTcp`. Soltar la
  `EscuchaTcp` o `cerrar_escucha` cierra la escucha y las conexiones que
  nadie aceptó. Un puerto, una escucha: otra da `PuertoOcupado`.
- **`conectar_tcp(remoto, local opcional, opciones, plazo) → ConexionTcp`**:
  con plazo; da `ConexionRechazada` (RST), `TiempoAgotado` (los reintentos del
  SYN), `PlazoVencido` (el plazo del que llama), `SinRuta` o `SinEnlace`.
- **`ConexionTcp`** (un canal de datos): `enviar`, `enviar_todo(datos,
  plazo)`, `recibir(buf, plazo)` (0 = fin de datos del otro lado), `leer`,
  `cerrar_escritura(plazo)` (envía FIN, sigue leyendo), `cerrar_lectura`,
  `abortar(plazo)` (RST) y `local`/`remoto`/`id`/`canal`. Los mensajes llevan
  `CabeceraTcp` (`DATOS`, `CERRAR_ESCRITURA`, `CERRAR_LECTURA`, `ABORTAR`; del
  servicio al cliente además `RESET`, `ERROR`, `CERRADA`) y hasta
  `MAX_DATOS_TCP` = 32768 bytes de datos. Soltar la conexión la cierra en orden
  (con datos sin leer, con RST). `Cliente::cerrar_tcp` la cierra y espera el
  resultado.
- **Opciones**: `sin_retraso`, `keepalive(activo, inactivo, intervalo,
  sondas)`, `opcion_tcp` (búferes) y `estado_tcp(id)` (`InfoTcp`). **Solo la
  conexión con el servicio que abrió o aceptó el socket** puede consultarlo o
  cambiarlo; otra recibe `SocketInexistente`. Quien abre una conexión desde otra
  conexión con el servicio (por ejemplo en otro hilo, porque `conectar_tcp`
  espera) consulta por esa misma ([E-126](../errores/E-126.md)).
- **Las esperas no bloquean al servicio.** `ACEPTAR_TCP` y `CONECTAR_TCP`
  quedan diferidas y se contestan cuando hay conexión o vence el plazo; el
  servicio sigue con los demás.
- **Nada se pierde si el cliente lee despacio.** Lo que llega de la red se
  queda en el búfer de recepción de la conexión, que cierra la ventana TCP; el
  servicio lo pasa al canal del cliente cuando éste tiene lugar (observa su
  `ESCRIBIBLE`). Al revés, solo lee el canal del cliente mientras el búfer de
  envío tiene espacio, así que un cliente más rápido que la red espera en la
  cola de su canal (hasta 4 MiB) y después en `DebeEsperar`.
- **Entrega por tandas** (2026-12-23): mientras se atienden las tramas que ya
  están en una interfaz, los datos de cada conexión se juntan y pasan a su canal
  al final de la tanda o al llenar un mensaje (`MAX_DATOS_TCP`); el FIN, el
  reinicio, el error y el cierre pasan enseguida, con los datos delante. Los ACK
  salen igual, segmento a segmento. De una interfaz externa se leen 64 tramas por
  vuelta del bucle y el puerto (espera por nivel) vuelve a avisar, así que una
  descarga continua no deja sin atender a los demás. Quien agregue otra entrada
  de tramas y la envuelva en `tcp_juntar` tiene que cerrarla con
  `tcp_entregar_juntado` en todos los caminos.
- **Errores**: el reinicio (`ConexionReiniciada`), el tiempo agotado y el
  cierre llegan por el canal de datos y salen en la siguiente `recibir` o
  `estado_tcp`, y también en el siguiente `enviar`: la `ConexionTcp` revisa
  sin bloquear lo que el servicio le avisó antes de escribir y devuelve el error
  terminal en vez de entregarlo al canal. El cliente acumula lo recibido mientras
  tanto (hasta 256 KiB).
- **Las dos familias**: `escuchar_tcp` con una `DirSocket` de IPv4, de IPv6 o
  `ambas()` (campo `ambas`, que viaja como familia 0, [E-138](../errores/E-138.md)); `conectar_tcp` con una dirección de IPv6 de enlace local
  pide ámbito (`FaltaAmbito`) y con un origen de otra familia da
  `FamiliaIncompatible`. `InfoTcp` y `InfoConexionTcp` llevan la dirección de 16
  bytes y la familia; el resumen del motor (ECN, TLP, RACK, sondas de MTU), con el
  de los fragmentos y la cola del bucle, sale en el `DETALLE` del bucle local `lo`
  y en el general (interfaz 0), con sus saltos de línea comprobados
  ([E-085](../errores/E-085.md), [E-127](../errores/E-127.md)).

### DNS (`dns.rs`, en la biblioteca cliente)
`Resolutor` consulta los registros A, AAAA y CNAME a los servidores de
`Cliente::dns_ip` (los de DHCP, los de DHCPv6 y los de los anuncios de router,
de las dos familias, en el orden de `DNS_IP`; un servidor de enlace local lleva
su interfaz como ámbito): `resolver(cliente, nombre, tipo, plazo)`,
`resolver_ipv4`, `resolver_ipv6`, `resolver_direcciones` (AAAA y A, con las de
IPv6 primero), `resolver_en(servidor…)`, `resolver_en_ip(DirSocket…)` y
`conectar_tcp(nombre, puerto…)`, que resuelve, **ordena las candidatas con
RFC 6724** (`ordenar_direcciones`), **alterna las familias** (RFC 8305 4: la
primera de la familia preferida, la primera de la otra, y así;
[E-130](../errores/E-130.md)) y las prueba en ese orden, 3 s por intento
mientras queden más, hasta que una conecta.
- Va **por UDP** con identificador y puerto de origen al azar; solo vale una
  respuesta del mismo servidor y puerto, con el mismo identificador y la misma
  pregunta. Si viene truncada (bit TC), repite **por TCP** (largo de 2 bytes
  delante). SERVFAIL, REFUSED y el silencio pasan al siguiente servidor;
  NXDOMAIN y «sin datos» no. Repite la
  misma consulta por UDP a 1, 2, 4, 4… s, con el mismo identificador y puerto, y vale la respuesta a
  cualquiera ([E-212](../errores/E-212.md)). Al último servidor le da todo el plazo; a los demás, 3 s.
  `resolver_direcciones` da a AAAA como mucho la mitad del plazo.
- Los nombres comprimidos solo aceptan punteros hacia atrás; un nombre de más
  de 255 bytes o con una etiqueta de más de 63 se rechaza (también al
  construir la consulta).
- **Caché con TTL** (positiva hasta el menor TTL, tope de un día; negativa según el
  SOA, tope de una hora) en dos niveles: la de cada `Resolutor` y la
  **compartida entre procesos que vive en el servicio `red`**
  (`CACHE_DNS_BUSCAR`, `CACHE_DNS_GUARDAR`, `CACHE_DNS_LIMPIAR`). El servicio no
  resuelve nada ni decide a quién preguntar: solo guarda, con su vida restante, lo
  que los resolutores encontraron (hasta 512 entradas; una entrada con vida 0 se
  borra). Cada `Resolutor` mira primero la suya y después la compartida.
- **Lista de búsqueda** (RFC 3397, 8106, 3646): `resolver_ipv4`, `resolver_ipv6`,
  `resolver_direcciones` y `conectar_tcp` completan el nombre con los dominios de
  `Cliente::dominios()` con `ndots` = 1: sin puntos, primero con cada dominio y al
  final solo; con puntos, solo y luego con los dominios; un nombre terminado en «.»
  es absoluto. Se pasa al siguiente candidato si el servidor dice «no existe» o «sin
  datos». `candidatos` da la lista, `resolver_buscando` y `resolver_buscando_en` la
  usan con un tipo de registro; `resolver` y `resolver_en*` preguntan el nombre tal cual.
- No hace EDNS0 ni DNSSEC.

### Módulo del RTL8168 (`usuario/controladores/red/rtl8168`)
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
- `SUSPENDIENDO`: cada Ethernet integrada queda quieta (`Comun::suspender`; lo que sigue es lo que hace el del RTL8168):
  avisos fuera, la cola de envío terminada (hasta 50 ms; lo que siga en ella
  se anota) y bus maestro apagado, así que no hay DMA. Mientras duerme, el
  manejador no toca ningún registro: no sondea el enlace, no atiende
  interrupciones y rechaza los envíos (`ErrorTx::Suspendido`). Luego da la
  conformidad. Las interfaces externas (RNDIS de `usb`) no tienen aparato
  propio y no se tocan.
- `REANUDADO` (despertó de S3 o de S4, o se canceló una suspensión o una
  hibernación, así que el chip puede estar intacto o reiniciado): `Comun::reanudar`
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
- Con el chip intacto y el enlace sin caer, la red pudo haber cambiado igual:
  IPv6 vuelve a pedir anuncios de router, deja los vecinos por comprobar, repite
  los informes MLD y, si había DHCPv6, confirma sus direcciones (`CONFIRM`; si
  el servidor dice que ya no están en el enlace, empieza de nuevo). Si el enlace
  cayó, `cambio_enlace` rehace todo al volver.
- Si el chip no responde al reanudar (lecturas de todo unos) o no se puede
  volver a tomar, el servicio suelta el manejador y vuelve a pedir el aparato al
  administrador cada 2 s, como cuando un aparato se retira.
- `ENERGIA` informa de la suscripción y de los contadores.

**Lo que no hace, a propósito:** ahorro de energía (ASPM, EEE), parches del PHY
que Linux carga como firmware, las ventanas ERI/OCP de las versiones G y H,
sumas de comprobación por hardware, VLAN, tramas grandes (jumbo),
Wake-on-LAN. Recibe y envía tramas de hasta 1514 bytes. Acepta multidifusión
(`AcceptMulticast` y `MAR0` y `MAR4` abiertos: lo necesita IPv6) y filtra en el
servicio por grupos unidos.

### Lo que la pila no hace
Solo reenvía paquetes si se enciende (ver «Reenvío entre interfaces»); no envía
anuncios de router, solo hace NAT de IPv4 en lo compartido (ni abre puertos hacia adentro ni
vuelve por la dirección externa a otro vecino), no comparte IPv6 ni reparte los prefijos que delega DHCPv6. No tiene
detección de dirección repetida por ARP en IPv4. IPv6: sin cabecera de
enrutamiento, AH ni ESP, sin jumbogramas, sin DAD optimista, sin direcciones
temporales ni `RECONFIGURE` de DHCPv6, sin NAT64. En TCP: TCP Fast Open, datos urgentes, Eifel, ajuste automático de los
búferes y pacing. DNS sin EDNS0 ni DNSSEC. La conexión a un nombre con dos
familias prueba una dirección tras otra (3 s cada una), no varias a la vez.

**Mediciones** ([medicion](medicion.md), opción de arranque `medir`): los contadores de cada interfaz y de TCP cada 5 s.

Los avisos a un suscriptor lento se guardan en su buzón y salen cuando hay lugar; solo se le quita si cierra o si su buzón está en el tope. Los datagramas y los avisos de error de un socket se siguen perdiendo con la cola llena, como en UDP. ([E-288](../errores/E-288.md); 2026-12-23, escrito, sin probar en la máquina real).

**Lo que un controlador recuerda** (`recuerdos.rs`, 2026-12-28, escrito, sin
compilar ni probar). Un controlador puede pedir que se conserve algo de su
aparato entre arranques (hoy, el emparejamiento de un
[iPhone](ctl-red-usb-iphone.md)). Queda en `/sistema/red-emparejados`, un archivo
por aparato (`0o600`), protegido por el cifrado del disco si lo hay. El contenido
no sale en el detalle ni en los diarios. `ALMACEN` (44) adjunta la conexión con
`archivos` y solo la acepta de quien arrancó el servicio o de quien él conectó:
quien la diera recibiría los secretos. `OLVIDAR_EMPAREJADOS` (45) borra todo;
además lo puede pedir una conexión dada con el super sudo. Sin almacén lo
pendiente queda en el controlador.

El disco lo toca el hilo `red-recuerdos`, no el de la red: `archivos` puede estar
esperando a `red` (una carpeta de red) y los dos quedarían detenidos. El servicio
le manda leer, guardar, borrar u olvidar todo, y recibe lo hecho por su puerto;
`ALMACEN` contesta enseguida y `OLVIDAR_EMPAREJADOS` cuando el hilo termina. El
controlador espera lo leído con un plazo y, si vence, empareja como si no hubiera
nada.

## Se toca libremente
- Los textos de los diarios y de los fallos.
- Los límites `MAX_SOCKETS`, `MAX_PINGS`, `MAX_DIARIO`, `MAX_DETALLE` y los
  tiempos de ARP y DHCP, mientras se cumpla lo prometido arriba.
- La tabla de versiones del chip (`identificar`), con la regla de marcar como
  conocida solo la que se haya visto en una máquina.
- Las métricas de las rutas.

## No tocar sin revisar
- `protocolo.rs` (formas, operaciones, motivos): ver la zona protegida.
- `gestor.rs#grupo_seguro` (de [controlador](controlador.md)): ver la zona protegida.
- `pila.rs#dhcp` y `nd6.rs#dad`: ver las zonas protegidas.
- `tcp/entrada.rs#validacion`, `tcp_servicio.rs#cookies` y `protocolo.rs#tcp`:
  ver las zonas protegidas.
- **Toda la aritmética de números de secuencia, de tiempos y de tamaños en
  `tcp/` usa `wrapping_*` o `saturating_*`**: el espacio de trabajo compila con
  `overflow-checks` y `panic = "abort"`, y una suma que desborda mata al
  servicio entero ([E-056](../errores/E-056.md)).
- **Todo constructor de `Tcb` deja puestas todas las marcas de secuencia y de
  ventana** (`snd_wl1`, `snd_wl2`, `irs`…), también el de las cookies
  ([E-055](../errores/E-055.md)).

## Dónde tener más cuidado
- **El módulo del RTL8168 solo se ha probado sin cable**, cuando era parte del servicio. Se escribió
  con la hoja pública y el comportamiento conocido del chip. La máquina de César
  no tiene cable en la Ethernet: en la máquina real se vio que arranca y se
  atiende; el envío y la recepción por el chip, la autonegociación y el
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
- **El TCP contra otros TCP solo se ha visto en la descarga HTTP por el celular**
  (2026-12-22): las demás pruebas de `inicio` lo usan por el bucle,
  contra un par que escribe `inicio` y, con enlace, contra el servidor DNS de
  la red. Lo que la red real haga con las opciones, las pérdidas y el MTU, y el
  rendimiento por el bucle (256 paquetes por vuelta), no se ha visto.
- **El bucle se atiende por vueltas.** Un envío grande por el bucle se
  reparte en vueltas de 256 paquetes; no hay prioridad entre clientes.
- **IPv6 no se ha visto con un router de verdad.** Las pruebas hacen de router,
  de vecinos y de servidor DHCPv6; la red de César no se ha probado con anuncios
  reales, conmutadores con vigilancia de MLD ni DHCPv6. Si la Ethernet no ve
  anuncios, IPv6 queda con la dirección de enlace local y el `DETALLE` lo dice.
- **El secreto de los identificadores de IPv6 es de quien arranca el servicio**: si no
  lo entrega, la dirección de enlace local y las estables cambian de un arranque a
  otro. Guardarlo (y dónde) le toca a quien arranca `red`; cuando haya almacenamiento
  propio, ahí.
- **Quitar el prefijo delegado suelta también las direcciones de DHCPv6**: `pedir_prefijo6(false)`
  hace `RELEASE` de todo el arrendamiento y vuelve a pedir lo que quede.
- **Un router por IPv6 con cabecera de enrutamiento** no se atiende: el reenvío solo mira la de salto a salto.
- **El MTU que aprendió el sondeo limita a las conexiones nuevas** al mismo destino
  (su techo es lo que se recuerda) hasta que vence la vigencia de 10 minutos.
- **Una prueba de `inicio` puede ser el único testigo**: las pruebas de IPv6,
  RACK, TLP, ECN y PLPMTUD corrieron por primera vez en la máquina real el
  2026-12-21; los fallos de la segunda corrida de ese día (E-136, E-138 a E-142) y
  el de la siguiente (E-144) se corrigieron, y en la última corrida de ese día
  pasaron completas.
- **Las cookies SYN no llevan la escala de ventana si el cliente no ofrece
  marcas de tiempo**: esas conexiones salen con escala 0 o no se aceptan.
- **Un solo bucle atiende todos los sockets TCP.** Una conexión que no se lee ni
  se escribe solo ocupa su búfer (hasta 4 MiB de cada lado); con 256 conexiones
  así son 2 GiB de memoria como tope: el tope de conexiones y el de búferes
  se cambian juntos.
- **Un proveedor que vuelve rápido rechaza su MAC.** Si el celular se
  desconecta y se vuelve a conectar antes de que `red` vea el canal cerrado,
  el nuevo registro da `YaExiste` (MAC repetida); el proveedor RNDIS
  reintenta cada 500 ms. Una interfaz externa con otra MAC no tiene ese caso.
- **Una interfaz externa sin su proveedor atento.** Mientras el proveedor no
  lea su canal, las tramas que `red` le escribe se acumulan hasta llenar la
  cola y entonces se descartan y se cuentan; ninguna espera por ella.
- **Lo que falta.** La pila no usa lo que un módulo anuncie en sus `Capacidades`
  (sumas, segmentación, VLAN, varias colas, filtros, MTU mayor, despertar por red):
  toda trama sale simple y con 1500 bytes. Las interfaces ofrecidas tampoco llevan sumas
  ni segmentación: cada casilla es una trama terminada.
- **Suscriptor lento.** Si su canal se llena, deja de estar suscrito sin
  aviso; tiene que volver a suscribirse y leer las interfaces.

## Pruebas
Sección «red en modo usuario» de `inicio` (declaración [inicio](inicio.md)).
Lanza el servicio con la conexión al administrador, y:
- (la Ethernet de la máquina va en su propia sección, «red por la Ethernet de la
  máquina», después de `usb`: su módulo puede venir de la USB)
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
  el retiro de la interfaz al cerrar su canal;
- **bucle local**: la interfaz `lo` (dirección, máscara, MTU, ruta, sin DHCP
  ni dirección fija), UDP por 127.0.0.1 y por otra de 127/8 con el origen
  igual al destino, un datagrama de 60 000 y uno de 65 507 bytes fragmentados
  y reensamblados, el de más de 65 507 rechazado, y que un datagrama a la
  dirección propia de la Ethernet no saca ninguna trama;
- **TCP por el bucle**: conectar y aceptar, 6 MiB en un sentido y 2 MiB en el
  otro con cada byte comprobado, FIN en los dos sentidos y TIME_WAIT en quien
  cerró primero; rechazo de un puerto cerrado en menos de un segundo; escuchar
  dos veces en el mismo puerto; plazo de aceptar; cierre a medias; RST con
  `abortar` (el otro lado recibe lo anterior y después `ConexionReiniciada`);
  opciones; que otra conexión no vea el socket; aviso de conexión lista;
  ocho conexiones a la vez sin mezclar sus datos;
- **TCP contra el par simulado** (la red de enfrente de la interfaz externa):
  el SYN (MSS, escala, SACK, marcas de tiempo, puerto efímero, «no
  fragmentar»), datos en los dos sentidos, retransmisión por vencimiento, un
  ICMP «fragmentación necesaria» con MTU 1000 (el segmento pasa de 1500 a
  menos de 1000 y el MSS baja; uno falso citando una secuencia que no está en
  vuelo no lo cambia), RST fuera de la ventana (ignorado), dentro y no exacto
  (ACK de desafío) y exacto (reinicio), una segunda conexión con otro número de
  secuencia y otro puerto, cierre ordenado, SYN sin respuesta (reintento a 1 s
  y fin a su plazo) y rechazo con RST;
- **SYN flood**: 70 SYN a un puerto que escucha (los 64 primeros embrionarios y el
  resto con cookie, que recuerda MSS, SACK, escala y marca de tiempo), un ACK
  falso que recibe RST, y una conexión corriente y una de cookie aceptadas e
  intercambiando datos;
- **fragmentos**: 3000 bytes de UDP salen en tres fragmentos con el mismo
  identificador y los desplazamientos 0, 1480, 2960; un datagrama de 4000
  llegado desordenado se reensambla; uno con un fragmento repetido llega una
  sola vez; y uno con un solapamiento de contenido distinto no llega;
- **TCP con RACK, TLP, ECN y sondeo del MTU** (`tcp_extras`): la sonda de cola
  antes del RTO, un hueco que se llena sin retransmitir, un segmento perdido con
  dos confirmados encima retransmitido tras la ventana de reordenamiento y la
  retransmisión perdida otra vez; la negociación de ECN y la reducción de la
  ventana una vez por ventana con CWR en el dato siguiente; ECT(0) en datos nuevos y
  CE → ECE por la cabecera IP; y un MTU que se aprende sin ICMP (bajar al piso y
  subir por bisección);
- **IPv6** (`ipv6`): `::1` (UDP con 60 000 bytes, un socket de las dos familias,
  familias incompatibles rechazadas, ping, TCP con 1 MiB y 512 KiB comprobados,
  un puerto de las dos familias por `127.0.0.1`, `::1` y `::ffff:127.0.0.1`,
  puerto cerrado, «puerto inalcanzable» en las dos familias); una interfaz
  externa que hace de enlace IPv6: la sonda de DAD desde `::` al grupo de nodo
  solicitado con límite 255, el informe MLDv2 con alerta de router, la solicitud
  de router, una dirección repetida hasta que IPv6 se apaga, y SLAAC con un
  anuncio (direcciones estable y temporal con su DAD, rutas, DNS, MTU, límite
  de saltos y un anuncio falso ignorado); ping a la puerta, a un destino remoto
  con la temporal, a un vecino (solicitud y anuncio), a uno ausente (tres
  solicitudes) y una redirección; eco de 1500 bytes en dos fragmentos justos al
  MTU, respuesta desordenada reensamblada, «paquete demasiado grande» que baja
  el MTU sin pasar de 1280, extensiones atravesadas y los dos «problema de
  parámetro» con su puntero; UDP por la red (origen, origen ajeno, «puerto
  inalcanzable» recibido y enviado con su límite); TCP por la red (MSS por el
  MTU del anuncio, MTU por ICMP, RST, pasiva, puerto cerrado, inalcanzable);
  DNS por IPv6 con la caché compartida y la conexión a un nombre con dos
  familias que pasa de IPv6 a IPv4 a los 3 s; configuración (orden de RFC 6724,
  dirección fija, privacidad, apagar y encender); el enlace que cae y vuelve; y
  DHCPv6 completo con `RELEASE` y `DECLINE`; DHCPv6 con confirmación rápida, un prefijo
  delegado, dominios, el camino largo con dirección y prefijo, `RELEASE` sin respuesta
  (4 intentos de 1, 2 y 4 s) y con respuesta (se detiene aunque IPv6 esté apagado);
  la lista de búsqueda (DNSSL con su vigencia y su retirada, los dominios de DHCP de
  IPv4, el orden de los candidatos y una resolución que llega por el segundo
  dominio); el reenvío de IPv4 y de IPv6 entre dos interfaces (apagado por omisión, TTL
  y límite de saltos, tiempo excedido, fragmentación necesaria y paquete demasiado
  grande, fragmentación de IPv4, descarte por la misma interfaz y solo la conexión
  inicial lo cambia) y el secreto de RFC 7217 (misma dirección con el mismo secreto,
  otra con otro, otra conexión rechazada);
- **IPv6 en la red real**, con enlace en la Ethernet: la dirección de enlace local
  con su DAD, un anuncio de router, la dirección global por SLAAC, la puerta de
  enlace IPv6 y el ping a ella, y un AAAA por el DNS que haya; si no hay
  Ethernet, enlace o un router que anuncie IPv6, se muestra como no soportada;
- **red real**, con enlace y dirección en la Ethernet: una consulta DNS por UDP
  al servidor que dio DHCP (y la segunda desde la caché, y un nombre que no
  existe) y una conexión TCP a su puerto 53 con una consulta por TCP; si no hay
  enlace o el DHCP no dio servidor DNS, la prueba se muestra como no
  soportada, con su explicación.

La sección «Red por el celular (RNDIS por USB)» de `inicio` usa este servicio
con el celular real: espera la interfaz externa `rndis` (MAC, MTU, enlace), le
pide `DHCP`, muestra dirección, máscara, puerta de enlace y DNS (con
`INTERFACES` y `DNS`), hace `PING` a la puerta de enlace, comprueba con `RUTAS`
que la ruta por omisión es la suya cuando la Ethernet no tiene cable, consulta
`example.com` a su DNS, pide una página por TCP, mide una descarga de hasta 2 MB
y, si el celular anuncia IPv6, comprueba la dirección de SLAAC, el ping a la
puerta y HTTP; si el celular no está, es «no soportado».

No toca ningún disco. Lo que no puede comprobar sin cable es el chip enviando
y recibiendo por el medio real; la prueba dice «sin enlace» en ese caso.
