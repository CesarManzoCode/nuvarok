---
id: usb
tipo: declaracion
capa: pieza
codigo: usuario/usb
depende_de: [comun, biblioteca, aparatos, administrador, programas, llamadas]
decisiones: [D-011, D-012, D-017, D-021, D-029, D-031, D-035, D-045]
errores: [E-009, E-023, E-045, E-046]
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
    motivo: "Es la interfaz que usan las clases presentes y las que se agreguen (el RNDIS del celular). Cambiarla rompe cada clase; agregar a ella es libre si no cambia lo que ya promete."
  - ruta: usuario/usb/src/lib.rs#EntradaUsb
    huella: ""
    motivo: "Las disposiciones de `Peticion`, `Respuesta`, `EntradaUsb` y `EventoUsb` (tamaños comprobados al compilar: 16, 24, 160 y 208 bytes) las comparten el servicio y sus clientes."
---

# usb

Servicio USB de modo usuario (`usuario/usb`, crate `usb`, programa `usb.elf`
del paquete de arranque). Maneja los controladores xHCI de la máquina (USB 2
y USB 3), enumera lo que cuelga de sus puertos (también detrás de
concentradores), atiende teclados y ratones HID y sirve el árbol y los
eventos por un canal. Es una pieza de modo usuario encima de los mecanismos
que el núcleo ya da (BAR, interrupciones MSI/MSI-X/INTx, dominios DMA con la
IOMMU; ver [aparatos](aparatos.md)): el núcleo solo reparte aparatos y esta
pieza pone la política y el protocolo ([D-021](../decisiones/D-021.md),
[D-031](../decisiones/D-031.md)). Pide cada controlador al
[administrador](administrador.md). Código propio, escrito contra las
especificaciones y sin copiar código de otro sistema
([D-011](../decisiones/D-011.md)). Investigación: [I-027](../investigacion/externa/I-027.md).

## Qué hace y qué promete

### Arranque
Todo el servicio es la función de biblioteca `usb::servir(canal,
administrador) -> i64` (`manejador.rs`; antes vivía en `main.rs`,
[E-046](../errores/E-046.md)): no vuelve mientras el servicio viva y devuelve
`-(Error)` si no puede arrancar. La llama `main.rs` (el programa `usb.elf`) o,
si los controladores xHCI comparten grupo de aislamiento con los aparatos de
otro manejador (en la máquina de César, el `01:00.0` con el SATA y la
Ethernet del chipset), el [anfitrion](anfitrion.md), que lo corre en un hilo
([E-045](../errores/E-045.md)). `usb::usa` dice qué aparatos maneja (xHCI);
la usa el anfitrión para saber qué grupos toca.

Como programa propio lo lanza `inicio` con `biblioteca::lanzar`. Su mensaje
inicial trae dos canales (`papel::CANAL`): `administrador` (una conexión con
el administrador de aparatos, de donde salen los controladores) y `usb` (el
canal del servicio). Si falta alguno, `main.rs` escribe cuál y termina con
`-(NoEncontrado)`. En el anfitrión recibe esos dos canales de él.

Pide la lista al administrador y toma cada aparato de clase `0x0C`, subclase
`0x03`, interfaz `0x30` (xHCI) que no sea desconocido ni retirado. El servicio
no pide nada más. El núcleo ya quitó cada controlador al firmware antes de encender la
IOMMU ([E-009](../errores/E-009.md)); el servicio lo recibe detenido.

Cada controlador falla por separado: lo que no arranque se anota completo
(`error!`, que va al registro del servicio y a la consola) y se sigue con el
siguiente. El servicio atiende aunque no tenga ningún controlador.

### Un controlador (`xhci`)
1. **Reinicio.** Espera que esté listo, lo detiene, `HCRST`, espera que esté
   listo otra vez.
2. **Memoria.** Un solo bloque contiguo de 1 MiB (si no hay, 512 o 256 KiB)
   fijado en el dominio DMA del aparato (`MemoriaContigua`, `DominioFijar`
   contiguo): DCBAA, tabla de scratchpads y scratchpads (los que pida el
   controlador, del tamaño de página que diga), anillo de órdenes y de
   eventos de 256 TRB, contextos de cada ranura, anillos de transferencia
   (64 TRB; 16 los de interrupción) y búferes. Se reparte en unidades de 256
   bytes con la alineación relativa a la dirección de bus. Lo que se reserva
   sale en ceros.
3. **Registros.** Número de ranuras, DCBAA, anillo de órdenes, interruptor 0
   (una tabla de un segmento, ERDP, ERSTBA al final).
4. **Interrupción.** Un solo interruptor (el 0). Prueba MSI-X, después MSI y
   después INTx; la primera que se pueda vincular a un puerto gana. Si
   ninguna, se sondea. La interrupción solo despierta al servicio: el anillo
   de eventos se lee también por sondeo, y el servicio vuelve a revisar a lo
   sumo cada 100 ms (5 ms si algún controlador se sondea), así que una
   interrupción perdida retrasa y no cuelga.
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
  puntero de desencolado») y devuelve el código exacto del controlador.
- **Interrupción y bulk:** `armar_periodica` (entrada que se rearma sola al
  terminar), `recibir` (una entrada), `enviar` (una salida), `cancelar`. Los
  búferes son del bloque DMA. Un error de una transferencia periódica
  detiene el endpoint, se recupera y se rearma; tras 5 errores seguidos se
  deja de leer y se anota.
- Un evento que no corresponde a ningún trabajo pendiente se anota y se
  ignora (algunos controladores AMD mandan un «éxito» espurio).
- **Todo corre en un solo hilo.** Una orden o una transferencia de control es
  bloqueante: mientras espera solo se anotan los resultados de lo demás
  (`procesar_eventos`); nada se entrega a una clase dentro de una espera.
  Las completadas se entregan después, desde `servir`.

### Capa de clases (`clases/`) — interfaz para clases nuevas
Cada clase vive en su módulo de `clases/` y no sabe nada de xHCI. Para
agregar una (por ejemplo RNDIS, para el celular `04e8:6864`, por transferencias
bulk y de interrupción) se escribe un tipo que implemente `Clase` y otro que
implemente `Manejador`, y se agrega una línea en `clases::registro()`. Nada
más cambia.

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
}
trait ContextoClase {   // lo que el controlador da al manejador
    fn aparato(&self) -> &InfoDispositivo;                             // ids, clase, velocidad, cadenas
    fn control(&mut self, SolicitudControl, salida: &[u8], max_entrada: usize) -> R<Vec<u8>>; // bloquea (3 s)
    fn armar_periodica(&mut self, endpoint: u8, largo: usize) -> R<()>; // entrada que se rearma sola
    fn enviar(&mut self, endpoint: u8, datos: &[u8], id: u64) -> R<()>; // salida (bulk o interrupción)
    fn recibir(&mut self, endpoint: u8, largo: usize, id: u64) -> R<()>; // entrada, una vez
    fn cancelar(&mut self, endpoint: u8) -> R<()>;
    fn publicar(&mut self, EventoUsb);                                  // a los suscriptores
    fn anotar(&mut self, String);                                       // al registro del servicio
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
(`esperar(plazo)`), `conectar` → otro `Cliente`, `registro(desde)`.
`usb::nombre_tecla`, `nombre_velocidad` y `nombre_clase` dan texto.

### Registro
Las últimas 600 líneas de lo que pasó (cada controlador, cada puerto, cada
aparato con sus ids, clase y descriptores, cada interfaz, qué clase la
atiende, cada fallo de orden o de transferencia con el código exacto del
controlador). Lo anotado con `error!` empieza con `ERROR ` y además sale por
la consola ([D-035](../decisiones/D-035.md)). Se lee con `REGISTRO`.

## Se toca libremente
- Los textos del registro y de los errores.
- Los tiempos de espera (debounce, reinicio, energía de los puertos) mientras
  no pasen del mínimo de la especificación.
- El orden y el contenido de `clases::registro()` (agregar clases).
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
- Las disposiciones de `Peticion`, `Respuesta`, `EntradaUsb` y `EventoUsb`
  (tamaños comprobados al compilar).

## Dónde tener más cuidado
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
- **Aparatos no entregados por el administrador:** si el aparato xHCI no se
  entrega (por ejemplo porque otro grupo lo tiene), el servicio lo anota y
  sigue; el aparato queda sin atender.
- **No se escribe en ningún aparato de almacenamiento.** Los aparatos USB de
  almacenamiento se enumeran y quedan sin clase; no hay manejador que los
  abra ([D-012](../decisiones/D-012.md)).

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
