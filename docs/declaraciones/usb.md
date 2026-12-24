---
id: usb
tipo: declaracion
capa: pieza
codigo: usuario/usb
depende_de: [comun, biblioteca, aparatos, administrador, red, programas, llamadas]
decisiones: [D-011, D-012, D-017, D-021, D-029, D-031, D-035, D-045, D-059]
errores: [E-009, E-023, E-042, E-043, E-045, E-046, E-143, E-167, E-168, E-169, E-170, E-171, E-195, E-215, E-285, E-288]
zonas_protegidas:
  - ruta: usuario/usb/src/xhci/puertos.rs#portsc
    huella: ""
    motivo: "Toda escritura de PORTSC parte de `portsc::NEUTRO` y agrega solo lo que se pide (reinicio, energía) y los bits de cambio que se borran. Escribir el valor leído deshabilitaría el puerto (el bit «puerto habilitado» se borra escribiendo 1) o repetiría un reinicio; el resultado es un puerto que parece muerto y que solo falla en la máquina real."
  - ruta: usuario/usb/src/xhci/anillo.rs#encolar
    huella: ""
    motivo: "Reglas de los anillos: el bit de ciclo del primer TRB de un trabajo se escribe al final (el controlador no debe ver un trabajo a medias), un trabajo nunca cruza el TRB de enlace (se rellena con TRB sin efecto) y el enlace se valida con el ciclo vigente antes de darle la vuelta. Un error aquí cuelga el controlador sin ningún mensaje."
  - ruta: usuario/usb/src/dma.rs#PoolDma
    huella: ""
    motivo: "Todo lo que el controlador lee o escribe (DCBAA, scratchpads, anillos, contextos, búferes) sale de un solo bloque contiguo fijado en el dominio DMA del aparato con la IOMMU; las direcciones que se le dan son de bus, nunca virtuales. Un trozo que no sea de este bloque, o que se libere mientras el controlador aún lo usa, es un fallo de DMA bloqueado por la IOMMU (E-009) o una corrupción de memoria."
  - ruta: usuario/usb/src/xhci/mod.rs#reiniciar
    huella: ""
    motivo: "Orden de arranque: detener, reiniciar (HCRST), programar los registros y solo después dar el bus maestro y poner a correr (`arrancar`). Con el bus maestro encendido antes de tener los anillos armados el controlador hace DMA hacia donde no debe."
  - ruta: usuario/usb/src/clases/mod.rs#ContextoClase
    huella: ""
    motivo: "Es la interfaz que usan las clases presentes (HID y el RNDIS del celular) y las que se agreguen. Cambiarla rompe cada clase; agregar a ella es libre si no cambia lo que ya promete."
  - ruta: usuario/usb/src/clases/rndis.rs#mensajes
    huella: ""
    motivo: "La forma en bytes de cada mensaje RNDIS (tipo, largo, desplazamientos contados desde el campo del identificador de la orden, y qué mensajes no llevan identificador, como `RESET_CMPLT`) y de los OID. Un desplazamiento errado no falla al compilar: el aparato contesta bien y el manejador lee otro campo, y la interfaz se rinde o toma por MAC lo que no lo es (E-043)."
  - ruta: usuario/usb/src/clases/rndis.rs#plazo
    huella: ""
    motivo: "Todo plazo que `Rndis::plazo` informa debe consumirse o reprogramarse en `Rndis::tic` bajo la misma condición. Un plazo vencido que `tic` no apaga hace que el servicio, que despierta en cada plazo, gire sin dormir y deje sin tiempo a los controladores, que es lo que mueve la red del celular (E-042)."
  - ruta: usuario/usb/src/lib.rs#EntradaUsb
    huella: ""
    motivo: "Las disposiciones de `Peticion`, `Respuesta`, `EntradaUsb` y `EventoUsb` (tamaños comprobados al compilar: 16, 24, 160 y 208 bytes) las comparten el servicio y sus clientes."
---

# usb

Servicio USB de modo usuario (`usuario/usb`, crate `usb`, programa `usb.elf`
del paquete de arranque). Maneja los controladores xHCI de la máquina (USB 2
y USB 3), enumera lo que cuelga de sus puertos (también detrás de
concentradores), atiende teclados y ratones HID y la red del celular por RNDIS
(que entrega al servicio [red](red.md)) y sirve el árbol y los eventos por un
canal. Es una pieza de modo usuario encima de los mecanismos
que el núcleo ya da (BAR, interrupciones MSI/MSI-X/INTx, dominios DMA con la
IOMMU; ver [aparatos](aparatos.md)): el núcleo solo reparte aparatos y esta
pieza pone la política y el protocolo ([D-021](../decisiones/D-021.md),
[D-031](../decisiones/D-031.md)). Pide cada controlador al
[administrador](administrador.md). Código propio, escrito contra las
especificaciones y sin copiar código de otro sistema
([D-011](../decisiones/D-011.md)). Investigación: [I-027](../investigacion/externa/I-027.md)
(xHCI, concentradores y HID) e [I-031](../investigacion/externa/I-031.md) (RNDIS).

## Qué hace y qué promete

### Arranque
Todo el servicio es la función de biblioteca `usb::servir(canal,
administrador, red) -> i64` (`manejador.rs`; antes vivía en `main.rs`,
[E-046](../errores/E-046.md)): no vuelve mientras el servicio viva y devuelve
`-(Error)` si no puede arrancar. `red` es `Option<Canal>`: una conexión con el
servicio [red](red.md), donde se registran las interfaces RNDIS del celular
(`usb::NOMBRE_CANAL_RED`); sin ella, lo anota en el registro y sigue, y las
interfaces RNDIS se listan (con su manejador, y su MAC, su MTU y su enlace en
el registro) y no se registran en ninguna red. La llama `main.rs` (el
programa `usb.elf`) o, si los controladores xHCI comparten grupo de
aislamiento con los aparatos de otro manejador (en la máquina de César, el
`01:00.0` con el SATA y la Ethernet del chipset), el [anfitrion](anfitrion.md),
que lo corre en un hilo ([E-045](../errores/E-045.md)). `usb::usa` dice qué
aparatos maneja (xHCI); la usa el anfitrión para saber qué grupos toca.

Como programa propio lo lanza `inicio` con `biblioteca::lanzar`. Su mensaje
inicial trae tres canales (`papel::CANAL`): `administrador` (una conexión con
el administrador de aparatos, de donde salen los controladores), `usb` (el
canal del servicio) y, **opcional**, `red`. Si falta alguno de los dos
primeros, `main.rs` escribe cuál y termina con `-(NoEncontrado)`; si falta
`red`, sigue sin ella. `inicio` lanza `red` antes que `usb`. En el anfitrión
recibe `usb` y `administrador` de él, y `red` es el extremo de un par de
canales cuyo otro extremo atiende el hilo de `red` como una conexión más
(solo si `red` corre en ese mismo anfitrión).

Pide la lista al administrador y toma cada aparato de clase `0x0C`, subclase
`0x03`, interfaz `0x30` (xHCI) que no sea desconocido ni retirado. Los
discos SATA son del servicio [disco](disco.md). De almacenamiento atiende las
memorias y discos USB de almacenamiento masivo que cuelgan de sus puertos (ver «Almacenamiento masivo»). El núcleo ya quitó cada controlador al firmware antes de encender la
IOMMU ([E-009](../errores/E-009.md)); el servicio lo recibe detenido.

Cada controlador falla por separado: lo que no arranque se anota completo
(`error!`, que va al registro del servicio y a la consola) y se sigue con el
siguiente. El servicio atiende aunque no tenga ningún controlador.

### Un controlador (`xhci`)
1. **Reinicio.** Espera que esté listo, lo detiene, `HCRST`, espera que esté
   listo otra vez.
2. **Memoria.** Un solo bloque contiguo de 2 MiB (si no hay, 1 MiB, 512 o 256 KiB)
   fijado en el dominio DMA del aparato (`MemoriaContigua`, `DominioFijar`
   contiguo): DCBAA, tabla de scratchpads y scratchpads (los que pida el
   controlador, del tamaño de página que diga), anillo de órdenes y de
   eventos de 256 TRB, contextos de cada ranura, anillos de transferencia
   (64 TRB; 16 los de interrupción) y búferes. Se reparte en unidades de 256
   bytes con la alineación relativa a la dirección de bus. Lo que se reserva
   sale en ceros, salvo los búferes de `enviar` y `recibir`
   (`reservar_sin_limpiar`), de los que solo se usa lo que se escribió.
3. **Registros.** Número de ranuras, DCBAA, anillo de órdenes, interruptor 0
   (una tabla de un segmento, ERDP, ERSTBA al final).
4. **Interrupción.** Un solo interruptor (el 0). Prueba MSI-X, después MSI y
   después INTx; la primera que se pueda vincular a un puerto gana. Si
   ninguna, se sondea. La interrupción solo despierta al servicio: el anillo
   de eventos se lee también por sondeo, y el servicio vuelve a revisar a lo
   sumo cada 100 ms (5 ms si algún controlador se sondea), así que una
   interrupción perdida retrasa y no cuelga. Los eventos se buscan en el
   anillo, en memoria: los registros de estado solo se leen si hay un evento,
   si llegó una interrupción o cada 10 ms (`REVISION_ESTADO`), y
   `InterrupcionConfirmar` se llama con esas dos últimas (2026-12-23).
5. **Arranque.** Bus maestro, `Run`, energía de los puertos y los que ya
   tienen algo conectado se anotan para atenderse.

Si el controlador deja de responder (lee todo unos, error del sistema o del
anfitrión), se marca muerto, se anota completo y no se vuelve a tocar.

### Puertos raíz y protocolos
Las capacidades «Supported Protocol» dicen qué puertos son USB 2 y cuáles USB
3, y el tipo de ranura de cada uno (se usa en «Habilitar ranura»). La
velocidad sale de la tabla de velocidades del protocolo.
- **USB 2:** 100 ms de espera para que la conexión se asiente, reinicio
  (`PR`), espera de `PRC`, comprobación de que quedó habilitado, 20 ms de
  recuperación.
- **USB 3:** se espera hasta 500 ms a `U0` con el puerto habilitado; si en
  ese tiempo no llega, o el enlace queda inactivo o en cumplimiento,
  reinicio en caliente (`WPR`, hasta 1,5 s); si aún no está en `U0`
  habilitado, un reinicio normal.
- Hasta 3 intentos por puerto; cada fallo se anota con su causa.
- Conexión y desconexión en caliente: un cambio de conexión en un puerto
  con aparato lo quita (y a todo lo que cuelgue de él) y, si sigue
  conectado, lo enumera de nuevo.

### Enumeración
Para cada aparato nuevo (de un puerto raíz o de un concentrador):
1. «Habilitar ranura» (con el tipo del protocolo), contexto de salida, de
   entrada, anillo del endpoint 0, DCBAA, «Direccionar aparato» (con
   `BSR = 0`; tamaño de paquete inicial 8 en baja velocidad, 64 en plena y
   alta, 512 en SuperSpeed).
2. Los primeros 8 bytes del descriptor de aparato dan el tamaño de paquete
   real del endpoint 0 (en SuperSpeed, 2^`bMaxPacketSize0`); si difiere, «Evaluar
   contexto».
3. Descriptor de aparato completo, hasta 4 configuraciones completas (hasta
   4096 bytes cada una), cadenas de producto y fabricante (idioma 0x0409 o el
   primero que declare). Una cadena o una configuración que no se lee se anota
   y se sigue; un plazo agotado o una desconexión abortan.
4. **Ruta (route string):** 4 bits por nivel de concentrador, el puerto del
   primero en los bits bajos (puertos mayores de 15 se anotan como 15).
   **TT:** un aparato de baja o plena velocidad detrás de uno de alta lleva
   la ranura y el puerto de ese concentrador; detrás de uno de plena
   velocidad hereda el del concentrador.
5. Clases: se ofrece la configuración a cada clase en el orden de
   `clases::registro()`; la primera configuración en la que alguna clase
   reclama algo es la que se usa. Los endpoints de las interfaces
   reclamadas se agregan con «Configurar endpoint» **antes** de
   `SET_CONFIGURATION`; después `SET_INTERFACE` si la alterna no es 0 y
   `Manejador::iniciar`. Un aparato que ninguna clase reclama queda
   direccionado y sin configurar; se anota y se muestra en el árbol.
6. Si falla algo de la enumeración, la ranura se deshabilita y se libera
   todo; el servicio sigue.

### Concentradores (`hub.rs`)
Clase 9, USB 2 y USB 3. «Configurar endpoint» del endpoint de interrupción,
`SET_CONFIGURATION`, en SuperSpeed `SET_HUB_DEPTH` (nivel − 1), descriptor de
concentrador (`0x29` o `0x2A`), `SET_INTERFACE(1)` si es de alta velocidad
con varios TT (protocolo 2), «Configurar endpoint» con solo el contexto de
ranura (concentrador, número de puertos, tiempo de pensar del TT, MTT), se
arma la lectura de cambios y se da energía a todos los puertos (espera
`bPwrOn2PwrGood` × 2 ms + 100 ms). Luego se recorren los puertos.

Cada mapa de cambios que llega se atiende con `GET_STATUS` del puerto, se
borran los bits de cambio (`CLEAR_FEATURE`, selectores `C_PORT_*`; los
específicos de SuperSpeed `C_BH_PORT_RESET`, `C_PORT_LINK_STATE` y
`C_PORT_CONFIG_ERROR`) y: si el aparato se fue, se quita junto con lo que
cuelgue de él; si hay uno nuevo, debounce de 100 ms, `PORT_RESET`, espera de
`C_PORT_RESET` (1 s), velocidad por los bits del estado del puerto, y se
enumera con su ruta y su TT. Hasta 3 intentos. Profundidad máxima: 5
concentradores.

### Transferencias
- **Control** (endpoint 0): etapa de configuración con datos inmediatos,
  datos, estado; el evento se espera hasta 3 s sondeando el anillo de eventos.
  Un STALL u otro error recupera el endpoint («Reiniciar endpoint» y «Fijar
  puntero de desencolado») y devuelve el código exacto del controlador. Una que
  vence sin evento se saca del anillo («Detener endpoint»): si se quedara, todas
  las siguientes del aparato vencerían detrás (E-170).
- **Interrupción y bulk:** `armar_periodica` (entrada que se rearma sola al
  terminar), `recibir` (una entrada), `enviar` (una salida), `cancelar`. Los
  búferes son del bloque DMA. Un error de una transferencia periódica
  detiene el endpoint, se recupera y se rearma; tras 5 errores seguidos se
  deja de leer y se anota, y volver a armarla empieza la cuenta (E-171). La
  recuperación descarta los demás trabajos del endpoint sin terminarlos: quien
  cuente lo que tiene en vuelo lo pone en cero ante el error (E-168).
  `armar_periodicas` deja varias a la vez, que se rearman cada una con su búfer;
  las que pasan de una solo se arman si queda libre más de la mitad del bloque
  DMA. `cancelar` sirve también en un endpoint que un error ya detuvo, y suelta
  los búferes después de detenerlo. `reiniciar_secuencia` pone en DATA0 un endpoint
  cancelado (lo quita y lo agrega con «Configurar endpoint»)
  ([E-285](../errores/E-285.md)).
- Un evento que no corresponde a ningún trabajo pendiente se anota y se
  ignora (algunos controladores AMD mandan un «éxito» espurio).
- **Todo corre en un solo hilo.** Una orden o una transferencia de control es
  bloqueante: mientras espera solo se anotan los resultados de lo demás
  (`procesar_eventos`); nada se entrega a una clase dentro de una espera.
  Las completadas se entregan después, desde `servir`.

### Capa de clases (`clases/`) — interfaz para clases nuevas
Cada clase vive en su módulo de `clases/` y no sabe nada de xHCI. Hoy hay dos,
en este orden: HID y RNDIS. Para agregar otra se escribe un tipo que
implemente `Clase` y otro que implemente `Manejador`, y se agrega una línea en
`clases::registro()`. Nada más cambia.

```text
trait Clase {
    fn nombre(&self) -> &'static str;
    // Qué interfaces de la configuración reclama; un Reclamo por manejador.
    fn reconocer(&self, aparato: &InfoDispositivo, configuracion: &ConfiguracionUsb) -> Vec<Reclamo>;
    // Arma el manejador (aún sin endpoints: lo que haya que pedir al aparato va en iniciar).
    fn crear(&self, aparato, configuracion, reclamo) -> R<Box<dyn Manejador>>;
}
trait Manejador {
    fn nombre(&self) -> String;
    fn iniciar(&mut self, ctx: &mut dyn ContextoClase) -> R<()>;      // aparato configurado, endpoints andando
    fn completada(&mut self, ctx, c: Completada);                      // terminó una transferencia armada
    fn plazo(&self) -> Option<Instante>;                               // cuándo quiere un tic (opcional)
    fn tic(&mut self, ctx, ahora: Instante);                           // venció el plazo (opcional)
    fn desconectado(&mut self, ctx);                                   // el aparato se fue (opcional)
    fn senal(&mut self, ctx, clave: u64);                              // pasó algo en el canal observado (opcional)
}
trait ContextoClase {   // lo que el controlador da al manejador
    fn aparato(&self) -> &InfoDispositivo;                             // ids, clase, velocidad, cadenas
    fn control(&mut self, SolicitudControl, salida: &[u8], max_entrada: usize) -> R<Vec<u8>>; // bloquea (3 s)
    fn armar_periodica(&mut self, endpoint: u8, largo: usize) -> R<()>; // entrada que se rearma sola
    fn armar_periodicas(&mut self, endpoint: u8, largo: usize, cuantas: usize) -> R<()>; // varias a la vez
    fn enviar(&mut self, endpoint: u8, datos: &[u8], id: u64) -> R<()>; // salida (bulk o interrupción)
    fn recibir(&mut self, endpoint: u8, largo: usize, id: u64) -> R<()>; // entrada, una vez
    fn cancelar(&mut self, endpoint: u8) -> R<()>;
    fn reiniciar_secuencia(&mut self, endpoint: u8) -> R<()>;           // DATA0 tras cancelar
    fn publicar(&mut self, EventoUsb);                                  // a los suscriptores
    fn anotar(&mut self, String);                                       // al registro del servicio
    fn observar(&mut self, &Canal) -> R<u64>;                           // despierta a Manejador::senal
    fn dejar_de_observar(&mut self, clave: u64);
}
```
- `Reclamo { interfaces: Vec<(número, alterna)> }`: un manejador puede
  atender varias interfaces (RNDIS usa dos: control y datos). El controlador
  agrega los endpoints de todas, pone la configuración y llama `iniciar`.
- `Completada { endpoint (bEndpointAddress), id (la que se dio; 0 en las
  periódicas), codigo (código del controlador), datos, transferidos }`;
  `bien()` es éxito o paquete corto.
- El manejador **no debe esperar**: solo `control` bloquea (con plazo); lo
  demás es asíncrono y termina en `completada`. Todo corre en el hilo del
  servicio.
- Al desconectar el aparato se llama `desconectado` una vez; después no llega
  nada y lo armado se descarta.
- Una configuración alterna de la interfaz se pide en el reclamo; la clase no
  elige configuraciones. La que se usa es la primera donde alguien reclame.
- Un aparato con interfaces de varias clases puede tener varios manejadores
  (un `Reclamo` por manejador, sin repetir interfaces).
- `observar(canal)` pone el canal en el puerto del servicio (`LEGIBLE` o
  `PAR_CERRADO`, por nivel) y devuelve la clave con la que se despierta al
  manejador: cuando el canal tiene algo, el servicio llama `senal(ctx, clave)`.
  La clave (`clases::clave_de_manejador`: controlador, ranura y posición del
  manejador, desde `1 << 32`) es propia de cada manejador, así que cada uno
  observa **un solo canal**. Mientras el canal siga legible, el servicio
  seguirá despertando al manejador: debe leerlo hasta vaciarlo o dejar de
  observarlo (`dejar_de_observar`). Al quitarse el aparato, el manejador debe
  dejar de observar en `desconectado`.

### HID (`clases/hid.rs`, `clases/hid_reporte.rs`)
Por cada interfaz de clase 3 con endpoint de interrupción de entrada:
1. Lee el descriptor de reporte y lo interpreta (variables y matrices,
   identificadores de reporte, valores con signo, páginas de teclado,
   escritorio —ratón, rueda— y consumidor). Sirve cualquier forma de reporte,
   así que los receptores combinados (teclado, ratón y teclas multimedia, como
   el `248a:16ab`) y los ratones con reportes largos (`258a:0051`) andan sin
   código propio.
2. Si no se puede leer o no trae teclas ni ratón y la interfaz es de arranque
   (subclase 1), `SET_PROTOCOL(0)` y el descriptor estándar de teclado o de
   ratón.
3. `SET_IDLE(0)` y se arma la transferencia de interrupción.

Cada reporte se compara con el anterior del mismo identificador: se publican
las teclas que se presionan y se sueltan (`EventoUsb` tipo `TECLA`, página y
código HID, modificadores vigentes; los modificadores también salen como
teclas `0xE0`–`0xE7`) y el movimiento y los botones del ratón (`RATON`:
`dx`, `dy`, rueda, rueda horizontal, botones, botones que cambiaron). La
repetición automática la hace el servicio: 500 ms de espera y 30 por segundo
para la última tecla presionada, con estado `REPETIDA`. Al desconectar se
sueltan las teclas retenidas.

### RNDIS (`clases/rndis.rs`) — la red del celular
Para el celular Samsung `04e8:6864` («conexión compartida por USB»), por la
especificación MS-RNDIS ([I-031](../investigacion/externa/I-031.md)). Un
manejador `rndis` por función.

**Qué reconoce.** Una interfaz de control `0xE0/0x01/0x03` o
`0x02/0x02/0xFF` (en la configuración alterna 0) con un endpoint de
interrupción de entrada, y su interfaz de datos: la que dice el descriptor
funcional «Union» de CDC o, si no hay, la de número siguiente; se prefiere
la de clase `0x0A` (datos CDC) y, si ninguna lo es, la primera que traiga un
bulk de entrada y uno de salida; los bulk pueden estar en la alterna 0 o, si
ahí no, en la primera alterna que los traiga (el controlador hace entonces
`SET_INTERFACE`). El reclamo lleva las dos interfaces. La configuración que
se usa es la primera en la que alguna clase reclama algo, así que un celular
con varias (almacenamiento, depuración, RNDIS) queda en la que trae RNDIS. La clase de almacenamiento masivo (`masa`) va después de HID y RNDIS en el registro de clases.

**Cómo habla.** Las órdenes van por `SEND_ENCAPSULATED_COMMAND` y las
respuestas se piden con `GET_ENCAPSULATED_RESPONSE` (1025 bytes) cuando el
aparato avisa `RESPONSE_AVAILABLE` por el endpoint de interrupción (se acepta la
forma de MS-RNDIS, un 1 de 32 bits, y la de CDC, E-167); si el aviso no llega, se
pregunta cada 300 ms. Un `STALL` o un byte cero al pedirla quieren decir que
todavía no hay respuesta. Una sola orden espera respuesta a la vez
(5 s como mucho); el manejador no espera: avanza por pasos desde `completada`
y `tic`.
1. `INITIALIZE` (versión 1.0, mensaje de hasta 16384 bytes). Sin respuesta en
   5 s: `RESET` y otra vez.
2. `QUERY` de la MAC (`OID_802_3_PERMANENT_ADDRESS`; si no la da,
   `OID_802_3_CURRENT_ADDRESS`), del MTU (`OID_GEN_MAXIMUM_FRAME_SIZE`), del
   estado del enlace (`OID_GEN_MEDIA_CONNECT_STATUS`) y de la velocidad
   (`OID_GEN_LINK_SPEED`, en unidades de 100 bps). Sin MAC, o con una MAC
   cero o de grupo, la interfaz no arranca. Lo que no se contesta de lo demás se
   anota y se sigue: MTU 1500 (un MTU de menos de 576 se cambia por 1500 y uno
   mayor que 1500 se acota a 1500, el máximo de una interfaz externa), con
   enlace, velocidad desconocida.
3. `SET` del filtro de paquetes (`OID_GEN_CURRENT_PACKET_FILTER`) a directos,
   difusión y toda la multidifusión. Si el aparato lo rechaza, la interfaz no
   arranca.
4. Se arma la recepción por el bulk de entrada (hasta 4 transferencias de 32 KiB a la vez), se registra
   la interfaz en `red` y se le informa el enlace. Si el aparato declaró un
   tamaño máximo de transferencia menor que el MTU más 58 bytes, el MTU baja.

Todo lo que no arranca queda en el registro con `ERROR`, su paso y su causa
completa, y la interfaz queda sin enlace (D-035). No es definitivo (E-169): el
manejador manda `HALT`, cancela las transferencias bulk y a los 5 s vuelve a
empezar desde `INITIALIZE`, hasta 5 veces; después queda quieto hasta que el
aparato se reconecte. Solo una desconexión durante el arranque lo descarta.

**En marcha.**
- *Tramas que salen.* `red` escribe cada trama en el canal de la interfaz; el
  servicio despierta al manejador (`observar`/`senal`), que las junta (hasta 128
  esperando; con el enlace caído se descartan y se cuentan) y las manda de a una
  en un `RNDIS_PACKET_MSG` (44 bytes de cabecera, sin datos fuera de banda) por
  el bulk de salida, hasta 8 transferencias en vuelo. Si el mensaje mide un
  múltiplo del paquete máximo del endpoint se le agrega un byte cero que el
  campo de largo no cuenta.
- *Tramas que entran.* Una transferencia por el bulk de entrada puede traer
  varios mensajes seguidos; cada `RNDIS_PACKET_MSG` bien formado (de 14 a 1522
  bytes de trama) se entrega a `red` por el canal. Un mensaje malo corta la
  transferencia y se cuenta; si el aparato alinea los mensajes y el siguiente no
  empieza donde acaba el anterior, se busca en el siguiente límite de
  alineación que declaró. Si el canal de `red` está lleno, las tramas esperan
  en orden (hasta 4096) y se vuelve a probar cada 1 ms; solo se descarta lo que
  pase de ahí (2026-12-23).
- *Enlace.* `INDICATE_STATUS` con `NDIS_STATUS_MEDIA_CONNECT` o
  `…_DISCONNECT`, por el endpoint 0 o por el bulk; se informa a `red` (dúplex
  completo, con la velocidad que dijo el aparato; el USB tiene un canal por
  sentido). Mientras esté caído se vuelve a preguntar cada 2 s; si la caída
  vino de una consulta, la primera trama que llegue también lo levanta.
- *Errores del bulk.* Un `STALL` se destraba en el aparato
  (`CLEAR_FEATURE(ENDPOINT_HALT)`) además de en el controlador; un error de
  envío deja en cero los envíos en vuelo (E-168).
- *Mantenimiento.* Contesta el `KEEPALIVE` del aparato y manda el suyo cada 5
  s. Tres sin respuesta seguidos, o cinco errores de recepción seguidos, hacen
  un `RESET` y se repite la secuencia (la interfaz conserva su registro en `red`
  y queda sin enlace mientras tanto); tras tres reinicios se rinde.
- *Desconexión en caliente.* `desconectado` imprime los contadores (tramas y
  bytes que entraron y salieron, descartes, errores) y suelta el canal de
  tramas: `red` ve el par cerrado y quita la interfaz con su dirección y sus
  rutas. Al volver a conectar el celular, la interfaz se registra otra vez; si
  `red` aún no retiró la anterior y rechaza la MAC repetida, se reintenta cada
  500 ms hasta 10 veces.

**Qué cuenta de sí.** `Manejador::detalle` da su paso, lo que declaró el
aparato, los contadores (avisos por forma, órdenes, respuestas, veces sin
respuesta, `KEEPALIVE`, tramas, bytes, errores) y la bitácora de los mensajes
con sus códigos: los primeros 60 y los últimos 60. El registro lleva además las
primeras 6 tramas de cada sentido. Se pide con la operación `DETALLE`.

**Con `red`.** La interfaz se registra con el nombre `rndis` (`red` agrega un
número si ya hay una), la MAC y el MTU del aparato, por la conexión que trajo
el mensaje inicial. Es lo único que este servicio le pide a `red`; la espera de
cada registro es la de su cliente (hasta 5 s) y bloquea al servicio mientras
tanto.

### Almacenamiento masivo (`clases/masa.rs`, `almacen.rs`)
Clase para memorias y discos USB con el protocolo solo-bulk (BOT) y órdenes
SCSI (clase 8, subclase 6, protocolo 0x50, con un bulk de entrada y otro de
salida; si el aparato ofrece también UAS como alterna de la misma interfaz, se
toma la BOT). Todo asíncrono, una orden a la vez:
- **Arranque:** INQUIRY, TEST UNIT READY cada 250 ms hasta 40 veces (el medio
  tarda en estar listo) y READ CAPACITY(10). Si algo falla, el aparato queda
  `FALLIDO` con el motivo completo, que sale en `ALMACENES`, en el registro y
  en la consola.
- **Una orden:** CBW por el bulk de salida, datos (a lo más 60 KiB), CSW de 13
  bytes. Las tres etapas se arman de una vez (2026-12-23) y sus finales se
  atienden en el orden del protocolo aunque lleguen en otro. Si una falla, lo
  armado detrás en su endpoint sale con la recuperación del endpoint; tras un STALL en datos de entrada el
  CSW se arma otra vez, y tras uno en datos de salida sirve el que
  ya estaba. STALL en los datos o en el CSW: `CLEAR_FEATURE(ENDPOINT_HALT)` y el CSW
  se lee de nuevo una vez. CSW con estado 1: REQUEST SENSE y la causa (clave,
  ASC, ASCQ) vuelve en el error. CSW inválido, error de transferencia, error de
  fase o plazo vencido (5 s al arrancar, 20 s después): recuperación de
  reinicio (detener los dos endpoints y volver su secuencia a cero, `Bulk-Only Mass Storage Reset`,
  `CLEAR_FEATURE` en los dos) y el error dice qué etapa y qué falló.
- **Servicio:** `ALMACENES` lista los aparatos (`InfoAlmacen`: id, listo o
  fallido, bloques, tamaño de bloque, vendedor, modelo, revisión, error);
  `ALMACEN_LEER`, `ALMACEN_ESCRIBIR` (READ/WRITE(10), ≤ 60 KiB por pedido) y
  `ALMACEN_VACIAR` (SYNCHRONIZE CACHE; un aparato que lo rechaza como petición
  ilegal, o sin dar ninguna causa, se da por vaciado, y se avisa una vez por aparato; [E-143](../errores/E-143.md), [E-215](../errores/E-215.md)). El servicio no
  se detiene mientras la orden corre (hasta 45 s): guarda el
  pedido, manda uno a la vez por aparato en el orden en que llegaron (un
  vaciado va después de las escrituras que se pidieron antes) y contesta al
  terminar; entretanto atiende las demás conexiones, el teclado, el ratón y la
  red del celular. Con 64 pedidos sin contestar deja de leer más hasta que haya
  lugar. Lo despierta la interrupción del controlador, con una revisión cada 5 ms
  por si se pierde (100 µs si se sondea). Antes de confirmar `SUSPENDIENDO`
  termina las órdenes en curso. Un error vuelve como `-(Error)` con
  todo el texto de la causa tras la cabecera, y también sale en la consola y en
  el registro como `ERROR`.
- **Cliente:** `Cliente::almacenes()` y `usb::BloquesUsb`, un trozo (aparato o
  partición) como `comun::bloques::AparatoBloques` para montar [fat](fat.md);
  `solo_lectura` se comprueba antes de salir al servicio y `ultimo_error` guarda
  el texto del último fallo. Lo que no cabe en un pedido se parte en el menor
  número de pedidos, parejos y de páginas de 4 KiB enteras.

### Protocolo (`usb::{Peticion, Respuesta, …}`)
Por un canal, con `CanalLlamar`. Cada petición empieza con `Peticion` (16
bytes: `operacion`, `desde`, `mascara`); cada respuesta con `Respuesta` (24
bytes: `estado` = 0 o `-(Error)`, `total`, `cantidad`, `restantes`,
`generacion`: suma de las generaciones de los controladores, sube con cada
conexión o desconexión).

| Operación | Petición | Respuesta |
|---|---|---|
| `LISTAR` (1) | `desde` | hasta 90 `EntradaUsb` desde ahí; `total` = entradas en total |
| `SUSCRIBIR` (2) | `mascara` (`ENTRADA` = teclas y ratón, `CONEXION` = conexiones) y una manija de canal | vacía; desde entonces, un `EventoUsb` por mensaje en ese canal |
| `CONECTAR` (3) | una manija de canal | vacía; ese canal queda como otra conexión |
| `REGISTRO` (4) | `desde` = número de línea | `total` = número de la línea siguiente, `cantidad` líneas y su texto (una por renglón); `restantes` = las que faltan |
| `ENERGIA` (5) | — | 40 bytes tras la `Respuesta`: `biblioteca::energia::InformeEnergia` (suscrito, `SUSPENDIENDO` y `REANUDADO` recibidos, veces que volvió a tomar un controlador, veces que no pudo) |
| `DETALLE` (10) | — | lo que cada manejador cuenta de sí (`Manejador::detalle`): por aparato una línea `usbN ranura R vvvv:pppp` y las suyas, como texto de una línea por renglón, hasta 32 KiB |

`EntradaUsb` (160 bytes): id, padre, controlador, tipo (controlador,
aparato, concentrador), velocidad, nivel, ranura, puerto raíz, puerto,
estado, ruta, ids, versión USB, clase, subclase, protocolo, interfaces (con
un resumen de las cuatro primeras: clase y si alguien la atiende), puertos
(los de un concentrador o controlador), nombre del aparato del administrador,
producto, fabricante y manejadores. `EventoUsb` (208 bytes): tipo (`TECLA`,
`RATON`, `CONEXION`, `DESCONEXION`; `RESINCRONIZADO` = 100 queda reservado para avisar a un suscriptor que perdió eventos), aparato de
origen, instante, y según el tipo la tecla, el movimiento o la entrada del
aparato. El árbol sale con cada controlador seguido de lo que cuelga de él
(padres antes que hijos). Un suscriptor cuyo canal se cierra o se llena deja
de estar suscrito sin aviso.

El cliente (`usb::Cliente`) envuelve las operaciones: `listar` (pide por
páginas hasta tener `total`), `suscribir(mascara)` → `Suscripcion`
(`esperar(plazo)`), `conectar` → otro `Cliente`, `registro(desde)`, `energia()`.
`usb::nombre_tecla`, `nombre_velocidad` y `nombre_clase` dan texto.

### Energía: dormir, hibernar y volver (`xhci/reanudar.rs`, `manejador.rs`)
El servicio se suscribe a los eventos de energía con `biblioteca::energia`
(un oyente `usb`; el proceso tiene una sola suscripción, que en el
[anfitrion](anfitrion.md) se reparte entre sus manejadores) y el programa la
pone en marcha con el recurso de energía de su mensaje inicial
(`energia`, `papel::RECURSO`). Su evento se observa en el mismo puerto que las
conexiones y las interrupciones (clave `1 << 31`). Sin el recurso el servicio
corre igual y lo escribe completo: no sabrá cuándo reanudar. Lo que atiende:
- **`SUSPENDIENDO`**: atiende lo que ya llegó (eventos y transferencias
  terminadas), queda *quieto* (no sirve controladores: ni interrupciones, ni
  cambios de puerto, ni los canales de las clases, que tocan el hardware; las
  conexiones de clientes se siguen atendiendo porque no tocan el hardware) y
  da su conformidad. **No detiene el controlador**: así, si la suspensión se
  cancela, los aparatos siguen como estaban; si durmió de verdad,
  `REANUDADO` lo ve en los registros.
- **`REANUDADO`** (de S3, de S4, o por una suspensión o hibernación
  cancelada: no se sabe cuál): sale de la quietud y, por cada controlador,
  comprueba que conserva lo programado: `USBSTS` sin `HCH` ni errores,
  `USBCMD.R/S`, `DCBAAP`, `CONFIG`, `ERSTBA`, `ERSTSZ` y `ERDP`.
  - Si lo conserva: vuelve a pedir la interrupción (el aparato pierde su MSI
    aunque lo demás siga) y marca para revisar los puertos conectados, con
    cambio de conexión o con un aparato que ya no está.
  - Si no: quita todos los aparatos **sin hablar con el controlador** (sus
    manejadores reciben `desconectado`; los suscriptores, el evento de
    desconexión; lo que estaba en vuelo se descarta), lo detiene y reinicia,
    pone en ceros el DCBAA y los scratchpads, arma anillos de órdenes y de
    eventos nuevos en la misma memoria de DMA, lo programa con interrupciones
    nuevas y lo arranca; los puertos con algo conectado se enumeran otra vez
    (suscriptores: evento de conexión; HID y RNDIS se levantan de nuevo).
  Lo que pasó queda en el registro (`al reanudar: …`); si volvió a tomar un
  controlador, además sale una línea por la consola; un fallo sale completo
  (`ERROR …`). `ENERGIA` cuenta las reanudaciones, las retomas y los fallos.
- **Una transferencia en vuelo no se da por buena.** `revisar_estado` da por
  perdido a un controlador que aparece detenido (`HCH`) sin que se lo hayan
  pedido: las órdenes y esperas fallan al instante con `Muerto` y el servicio
  no sirve ese controlador hasta que `reanudar` lo devuelve a la vida.
- **El traspaso de BIOS** (`USBLEGSUP`) no se repite aquí: lo hace el núcleo
  después de restaurar una hibernación, antes de descongelar
  (`quitar_controladores_del_firmware`).

### Registro
Las últimas 600 líneas de lo que pasó (cada controlador, cada puerto, cada
aparato con sus ids, clase y descriptores, cada interfaz, qué clase la
atiende, cada fallo de orden o de transferencia con el código exacto del
controlador). Lo anotado con `error!` empieza con `ERROR ` y además sale por
la consola ([D-035](../decisiones/D-035.md)). Se lee con `REGISTRO`.

**Mediciones** ([medicion](medicion.md), opción de arranque `medir`): anota cada orden de almacenamiento con su operación, bloque, tamaño y duración.

Los avisos a un suscriptor lento se guardan en su buzón y salen cuando hay lugar; solo se le quita si cierra o si su buzón está en el tope. ([E-288](../errores/E-288.md); 2026-12-23, escrito, sin probar en la máquina real).

## Se toca libremente
- Los textos del registro y de los errores.
- Los tiempos de espera (debounce, reinicio, energía de los puertos) mientras
  no pasen del mínimo de la especificación.
- El orden y el contenido de `clases::registro()` (agregar clases).
- Los tiempos y los límites del RNDIS (sondeo de 300 ms, plazo de 5 s, período
  del `KEEPALIVE`, reinicios, tramas en espera y en vuelo, tamaño de los
  búferes) mientras se cumpla lo prometido arriba.
- Agregar campos a `ContextoClase` con valor por omisión o métodos nuevos.
- Los nombres de teclas de `nombre_tecla`.
- El tamaño del bloque DMA y de los anillos mientras sigan siendo potencias de
  dos y quepan en el bloque.

## No tocar sin revisar
- `xhci/puertos.rs#portsc`: toda escritura parte de `portsc::NEUTRO`; nunca
  se escribe el valor leído.
- `xhci/anillo.rs#encolar`: ciclo del primer TRB al final, nada cruza el
  enlace.
- `dma.rs#PoolDma`: todo lo del controlador sale del bloque fijado en la
  IOMMU; las direcciones son de bus.
- `xhci/mod.rs#reiniciar` y `arrancar`: el orden detener → reiniciar →
  programar → bus maestro → correr.
- `clases/mod.rs#ContextoClase`: la comparten todas las clases.
- `clases/rndis.rs#mensajes` y `#plazo`: ver las zonas protegidas.
- Las disposiciones de `Peticion`, `Respuesta`, `EntradaUsb` y `EventoUsb`
  (tamaños comprobados al compilar).

## Dónde tener más cuidado
- **El RNDIS se probó con el celular el 2026-12-22** (DHCP, ping, DNS y HTTP), y solo con ese aparato. Está escrito contra
  MS-RNDIS y el comportamiento conocido del RNDIS de Android
  ([I-031](../investigacion/externa/I-031.md)); lo que el Samsung hace de más
  o de menos (qué configuración trae con el uso de internet por USB activo, qué
  contesta a cada OID, el filtro de paquetes que acepta, si anuncia varios
  paquetes por mensaje) solo se ve conectándolo. Lo primero que se mira es el
  detalle del manejador y el registro del servicio, que llevan cada mensaje de
  la secuencia de arranque, y la sección `rndis` de `inicio`. La desconexión, el
  apagar y encender la conexión compartida y el cambio de configuración se
  atienden por la enumeración (aparato que se va, aparato que llega); ninguna
  prueba automática puede provocarlos.
- **Cada mensaje RNDIS tiene su propia disposición** (E-043): los
  desplazamientos de los datos se cuentan desde el campo del identificador de
  la orden, y `RESET_CMPLT` e `INDICATE_STATUS` no llevan identificador.
- **Plazos de un manejador** (E-042): un plazo que `plazo()` informa y `tic`
  no consume hace que el servicio gire sin dormir.
- **La recepción se arma antes de informar el enlace a `red`**: lo primero que
  sale por una interfaz con enlace es un DHCP y su respuesta no debe perderse.
- **El servicio espera a `red` mientras registra la interfaz** (hasta 5 s por
  intento): en ese tiempo no atiende controladores. Es corto si `red` está
  viva; si `red` se colgó, el celular tarda en arrancar y el resto del USB se
  atrasa.
- **Un solo canal observado por manejador** (`observar`): el RNDIS usa el de
  tramas de `red`. Mientras ese canal tenga mensajes sin leer, el servicio
  despierta al manejador una y otra vez; por eso se lee hasta vaciarlo (con
  un tope por aviso, que el nivel vuelve a despertar) y se deja de observar
  si el canal falla.
- **Todavía no se ha corrido en la máquina real.** El código está escrito
  contra las especificaciones y compila, pero lo que cada controlador de la
  máquina hace de más o de menos (el 1022:43bc del chipset, los dos
  1022:1639 del procesador) solo se sabe al arrancar desde USB. Lo primero
  que se mira es el registro del servicio que muestra `inicio`.
- **Un solo hilo.** Una enumeración larga (concentradores, aparatos lentos)
  deja sin responder el canal mientras dura; el cliente tiene su propio
  plazo (5 s por omisión). Un aparato que no responde cuesta hasta 3 s por
  transferencia de control.
- **Orden de «Configurar endpoint» y `SET_CONFIGURATION`.** Los endpoints se
  configuran antes; algunos controladores exigen lo contrario y otros no
  toleran el cambio. Si una máquina lo pide, se cambia en `asignar_clases` y
  en `configurar_hub`.
- **«Configurar endpoint» de solo el contexto de ranura** (para marcar un
  concentrador) es lo que hacen los demás sistemas; si el controlador
  rechaza esa orden, el concentrador no queda listo.
- **Baja y plena velocidad detrás de concentradores de alta velocidad** dependen
  de los campos de TT y de la cadena de ruta; un error en ellos no se ve con
  aparatos de alta velocidad.
- **Cada controlador es independiente, pero no sus grupos de aislamiento:** si
  dos controladores comparten grupo, el administrador los entrega a un mismo
  dueño; este servicio usa una sola conexión. Si el grupo lo comparte con
  aparatos de otro manejador, el servicio corre en el [anfitrion](anfitrion.md)
  con él (un proceso, un dueño); en otro proceso recibiría `Ocupado`.
- **Una interrupción pendiente de INTx se confirma después de vaciar el anillo**
  y de borrar `IP` y `EINT`; invertir el orden provoca una tormenta.
- **Los búferes DMA de una transferencia cancelada o descartada se liberan
  después de que el controlador soltó el trabajo** (tras «Detener endpoint» o
  «Reiniciar endpoint»), nunca antes.
- **Reanudar con aparatos USB reinicia todo lo que cuelga del controlador
  que se perdió.** Un teclado o un ratón vuelven a aparecer como conexiones
  nuevas (los suscriptores reciben desconexión y conexión), y el celular por
  RNDIS vuelve a negociar y a registrar su interfaz en `red`. Lo que un
  cliente tenía abierto con un aparato (una transferencia, un canal de
  tramas) falla; no se retoma.
- **Quieto no es detenido.** Entre `SUSPENDIENDO` y `REANUDADO` el controlador
  sigue corriendo para el hardware (puede llenarse su anillo de eventos si un
  ratón se mueve mientras tanto); al reanudar, el anillo se procesa o, si el
  controlador se perdió, se rehace.
- **Un proceso que oye la energía cambia el botón de encendido.** El núcleo
  apaga en orden con el botón solo si nadie escucha los eventos de energía;
  con el servicio suscrito basta que esté vivo `politica-energia` para
  atender el botón, y si ese servicio no corre el botón no hace nada.
- **No probado en la máquina real:** ninguna suspensión ni hibernación se ha
  hecho con el servicio corriendo; esto es lo que hace el código.
- **Aparatos no entregados por el administrador:** si el aparato xHCI no se
  entrega (por ejemplo porque otro grupo lo tiene), el servicio lo anota y
  sigue; el aparato queda sin atender.
- **Escribir en un aparato de almacenamiento USB.** El servicio no escribe por
  su cuenta; escribe lo que un cliente le pide por `ALMACEN_ESCRIBIR`, en el
  aparato que nombra y sin más filtro que el rango del aparato. Quien pide
  escribir debe haber reconocido antes el aparato: `inicio` guarda su
  informe en la USB de la que arrancó (declaración [inicio](inicio.md),
  «Informe en la USB») y el ancla decide por los demás ([ancla](ancla.md)).
- **Almacenamiento masivo probado solo con una memoria.** Escrito contra la
  especificación BOT y SCSI; en la máquina real guardó el informe de `inicio` en
  la Kingston DataTraveler 2.0 (2026-12-21). No hay UAS, ni READ CAPACITY(16) (más de 2 TiB), ni varios LUN.

## Pruebas
Sección «USB (servicio en modo usuario)» de `inicio` (declaración
[inicio](inicio.md)), que se corre arrancando desde USB en la máquina real:
1. Lanza `usb.elf` con una conexión nueva con el administrador y el canal del
   servicio.
2. Pide el árbol hasta que deja de cambiar (hasta 12 s) y lo muestra con
   sangría: controladores, concentradores y aparatos con ids, clase,
   velocidad, versión USB, puerto raíz, ruta, producto, fabricante,
   interfaces (con `*` las atendidas) y manejador. Falla si no hay ningún
   controlador o si hay una interfaz HID sin manejador.
3. Lee el registro del servicio y muestra sus últimas 60 líneas; falla, con
   todas las líneas, si alguna empieza con `ERROR`.
4. Se suscribe (`ENTRADA` y `CONEXION`) y durante 10 s muestra en pantalla,
   con un aviso, cada tecla (nombre, estado, página y código HID,
   modificadores), cada movimiento del ratón y cada conexión; cuenta lo que
   llega. Que nadie toque nada no es un fallo: lo dice.

5. Pregunta `ENERGIA` y comprueba que el servicio está suscrito a los eventos
   de energía (`suscrito` = 1) y que no ha fallado ninguna reanudación
   (`fallidos` = 0). Solo lee; ninguna prueba duerme ni hiberna la máquina.

El lanzamiento le da, además, una conexión con el servicio `red` (canal
`red`), obtenida con `conectar_canal` del servicio que la sección `red` dejó
corriendo; si esa sección no lo dejó, se lanza sin ella.

Después, la sección «Red por el celular (RNDIS por USB)» de `inicio` (declaración
[inicio](inicio.md)), en la máquina real con el celular conectado y el uso de
internet por USB activo: ve el celular `04e8:6864` en el árbol y su manejador
`rndis`; ve en `red` la interfaz `rndis` con su MAC, su MTU y su enlace; pide
DHCP por `red`; hace ping a la puerta de enlace; consulta DNS y HTTP; mide una
descarga corta; prueba IPv6 si el celular lo anuncia; y muestra el detalle del
manejador. Si el celular no está conectado, o está con la conexión compartida
apagada, es «no soportado» con su explicación; si está como `04e8:6864` pero
ningún manejador atiende su RNDIS, falla con el registro del servicio.
