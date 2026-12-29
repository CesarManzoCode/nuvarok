---
id: administrador
tipo: declaracion
capa: pieza
codigo: usuario/administrador
depende_de: [comun, biblioteca, controlador, aparatos, programas, llamadas, disco]
decisiones: [D-011, D-012, D-017, D-021, D-029, D-030, D-035, D-045, D-009]
errores: [E-023, E-045, E-288, E-434]
zonas_protegidas:
  - ruta: usuario/administrador/src/main.rs#obtener
    huella: ""
    motivo: "Política de entrega: el almacenamiento (clase 0x01) se entrega como cualquier otro aparato, y da todas las funciones de un mismo grupo de aislamiento a un solo dueño: una conexión, o varias abiertas con `CONECTAR_MISMO_DUENO` desde la misma (el dueño es la conexión raíz; `CONECTAR` abre una raíz nueva, así que el reparto entre manejadores de procesos distintos sigue protegido). El núcleo ve al servicio como dueño de todo lo que obtiene, así que la regla del grupo solo la cumple este servicio. Quien reciba un controlador de almacenamiento puede escribir en sus discos: por eso la declaración disco manda que solo ella lo pida."
  - ruta: usuario/administrador/src/lib.rs#rutas
    huella: ""
    motivo: "La ruta y el nombre de cada aparato salen de aquí y los usan el servicio y sus clientes. Si cambia la forma de calcularlos, cambian los nombres de los aparatos de todos los programas que los guardaron."
---

# administrador

Administrador de aparatos de modo usuario (`usuario/administrador`, crate
`administrador`, programa `administrador.elf` del paquete de arranque). Es
la pieza lista de aparatos ([D-030](../decisiones/D-030.md)): lo que en
Linux hace udev. Recorre el árbol de aparatos del núcleo, le da a cada uno
un nombre estable, lleva la lista al día cuando un aparato aparece o
desaparece, avisa a quien se suscriba y entrega la manija de un aparato al
manejador que la pide. La política vive aquí y no en la base
([D-021](../decisiones/D-021.md)); el mecanismo (avisos de presencia,
`AparatoEventos`) está en la declaración [aparatos](aparatos.md).
Investigación: [I-020](../investigacion/externa/I-020.md),
[I-058](../investigacion/externa/I-058.md).

## Qué hace y qué promete

### Arranque
Lo lanza `inicio` con `biblioteca::lanzar` (`ProcesoCrear`, `ProcesoCargar`,
`HiloCrear`, `ProcesoDarManija`, `ProcesoIniciar`). Su mensaje inicial trae, además de lo
propio, dos manijas:
- `papel::RECURSO` (índice `TipoRecurso::Aparatos`): el recurso de aparatos.
- `papel::CANAL` con nombre `aparatos`: su primera conexión.

Si falta alguna, escribe qué faltó y termina con `-(NoEncontrado)`. Al
arrancar se suscribe primero a los avisos del núcleo (`AparatoEventos`,
clave 1) y después lee la lista (`AparatoEnumerar`): lo que cambie en medio
llega como aviso. No obtiene ni toca ningún aparato por su cuenta.

### Protocolo (`administrador::{Peticion, Respuesta, …}`)
Por un canal, con `CanalLlamar`. Cada petición empieza con `Peticion`
(72 bytes: `operacion`, `desde`, `nombre[64]`); cada respuesta con
`Respuesta` (24 bytes: `estado` = 0 o `-(Error)`, `total`, `cantidad`,
`generacion` del último aviso aplicado).

| Operación | Petición | Respuesta |
|---|---|---|
| `LISTAR` (1) | `desde` | hasta 128 `EntradaAparato` desde ahí |
| `SUSCRIBIR` (2) | una manija de canal | vacía; desde entonces, un `EventoAparato` por mensaje en ese canal |
| `OBTENER` (3) | `nombre`: nombre o ruta | la manija del `Aparato` (movida) |
| `CONECTAR` (4) | una manija de canal | vacía; ese canal queda como otra conexión, con dueño propio |
| `CONECTAR_MISMO_DUENO` (5) | una manija de canal | vacía; ese canal queda como otra conexión que cuenta como la misma dueña que la que la pidió |
| `PUBLICAR` (6) | lo publicado y el canal del proveedor | su identificador |
| `RETIRAR` (7) | el identificador | vacía |
| `IDENTIDAD` (8) | nombre o ruta | con qué se elige en el catálogo |
| `PLANTILLA` (9) | nombre o ruta de uno del ACPI | los bytes de su `_CRS` |
| `OBTENER_DE_BUS` (10) | nombre de uno del ACPI que cuelga de un bus | su manija |
| `ACOMPANANTE` (11) | nombre de una función PCI ya tomada | la manija de su aparato del ACPI, si tiene |

`EntradaAparato` (120 bytes): dirección, padre (`SIN_PADRE`), ids, subsistema y
revisión (`identidad()` los junta para el [catálogo](catalogo.md)), clase,
grupo, `estado` (`ENTREGADO`, `RETIRADO`, `DESCONOCIDO`), proceso al que el
núcleo lo entregó, nombre y ruta. `EventoAparato` (144 bytes): generación,
evento (`comun::llamadas::evento_aparato`, o `RESINCRONIZADO` = 100), detalle
y la entrada del aparato tal como quedó.

Un aviso del núcleo sobre una función que no está en la lista hace que la vuelva a leer;
los que ya tenían nombre lo conservan.

El cliente (`administrador::Cliente`) envuelve las cuatro operaciones:
`listar` (pide por páginas hasta tener `total`), `suscribir` → `Suscripcion`
(`esperar(plazo)`), `obtener(nombre)` → `Aparato`, `conectar` → otro
`Cliente`; `conectar_canal` abre otra conexión y devuelve solo el extremo
del canal, para entregárselo a otro programa en su mensaje inicial (así
reciben su conexión los servicios [disco](disco.md) y [red](red.md)), y
`conectar_canal_mismo_dueno` es como `conectar_canal` con `CONECTAR_MISMO_DUENO`
(la usa el [anfitrion](anfitrion.md) para darle a cada manejador de su proceso
una conexión propia sin que choquen entre sí), y `en_canal` entrega el canal
de una conexión ya abierta, consumiendo al
cliente (así la reciben [sonido](sonido.md) y [usb](usb.md)). El otro
programa la envuelve con `Cliente::nuevo`.

### Aparatos que no son PCI (`publicado.rs`, `no_pci.rs`)
Entran en la misma lista, con los mismos avisos y el mismo `OBTENER`. `EntradaAparato::bus`
dice de qué bus son y su `direccion` lleva el bit 31. Investigación:
[I-064](../investigacion/externa/I-064.md).
- **Del ACPI**: los enumera el administrador al arrancar, con ruta `acpi:<ruta>`. Se
  entrega la manija del núcleo y un `Testigo`, que se suelta después de ella.
- **Publicados**: `Cliente::publicar(&AparatoPublicado, proveedor: Canal) -> id` y
  `retirar(id)`. Al pedir uno, el administrador manda al proveedor una `Apertura` con un
  canal nuevo y un testigo; el cliente recibe el otro extremo (`Obtenido::Remoto`). Queda
  libre cuando el proveedor suelta el testigo. Si el proveedor cierra su canal, se retiran
  los suyos. Su ruta no puede empezar por `pci` ni `acpi:`.
- Un solo dueño, como los demás. `Cliente::tomar` da cualquiera de los tres.
- Uno del ACPI que cuelga de un bus lleva `EN_BUS`: solo lo toma quien maneja el bus
  (`tomar_de_bus`), que lo publica con su conexión.

### Nombres estables
- **Ruta** (`rutas`): `pci<segmento>/<dd>.<f>/<dd>.<f>/…`, desde el bus
  raíz hasta la función, siguiendo `InfoAparato.padre`. No lleva números de
  bus (los reparte el firmware y cambian si se agrega una tarjeta); cambia
  solo si el aparato cambia de lugar. Si la cadena de padres no llega al bus
  raíz, la ruta termina en `/?`.
- **Nombre** (`nombres`): prefijo por clase (`prefijo_clase`:
  `almacenamiento`, `red`, `pantalla`, `multimedia`, `memoria`, `puente`,
  `comunicacion`, `sistema`, `entrada`, `usb`, `smbus`, `serie`,
  `inalambrico`, `cifrado`, `adquisicion`, `acelerador`, `aparato`) y un
  número por clase, repartido en el orden de las rutas. Con el mismo equipo,
  el mismo aparato tiene el mismo nombre en cada arranque.
- Lo que se conecta después (`nombres_al_dia`) toma el primer número de su
  clase que nadie usó desde el arranque; ningún nombre dado cambia ni pasa a
  otro aparato, y lo que vuelve a la misma ruta recupera el suyo.
- Los nombres son únicos en toda la lista: un aparato publicado o del ACPI no toma el de una
  función PCI, ni al revés. Los PCI del arranque se numeran primero, así que los suyos no
  dependen de lo que se conecte por USB ([E-434](../errores/E-434.md)).
- Un aparato que responde y el núcleo no pudo registrar se llama `desconocido<n>`, con la ruta de la función del registro que estaba
  en ese lugar o, si no, `pci<seg>/bus<bb>/<dd>.<f>`.

### Lista al día
Cada aviso del núcleo trae su generación. Si es la siguiente a la última
aplicada, se aplica: `RETIRADO`/`REGRESO` cambian el estado, `ENTREGADO`
anota el proceso, `SOLTADO` lo borra y libera al dueño, `DESCONOCIDO` agrega
(o actualiza) una entrada desconocida y `DESCONOCIDO_RETIRADO` la quita.
`NUEVO` relee la lista del núcleo si la función no estaba ya: desde ahí se
obtiene como cualquiera. `RETIRADO` con detalle 1 (salió del registro) marca la
entrada, la manda en el aviso, la quita con su dueño y relee la lista.
`PEDIDO_EXPULSION` y `EXPULSION_CANCELADA` se reenvían con la entrada. Si
falta alguna generación, vuelve a leer la lista entera y manda
`RESINCRONIZADO` a los suscriptores antes del aviso. Un aviso de generación
ya reflejada se descarta. Cada aviso aplicado se reenvía a cada suscriptor;
el que no lo recibe (cerró o tiene la cola llena) deja de estar suscrito.

### Entrega (`OBTENER`)
- Por nombre o por ruta; un desconocido o retirado da `NoEncontrado`.
- **Almacenamiento (clase 0x01): se entrega como lo demás.** Los controladores
  SATA los pide el servicio [disco](disco.md), que solo escribe cuando un
  cliente con derecho de escritura se lo pide.
- Si otro dueño tiene una función del mismo grupo de aislamiento: `Ocupado`.
  El dueño de una conexión es su raíz: la propia si se abrió con `CONECTAR`
  (o es la primera), la de quien la abrió si fue con `CONECTAR_MISMO_DUENO`.
  Una conexión abierta así puede obtener funciones del mismo grupo que las de
  su raíz y sus hermanas; solo debe dársela a código del mismo proceso (el
  anfitrión), porque la regla del grupo supone que quien lo tiene es un solo
  proceso ([E-045](../errores/E-045.md)).
- Lo demás lo decide el núcleo (`AparatoObtener`: lo del sistema
  `SinDerechos`, lo ya entregado `Ocupado`). El error del núcleo vuelve tal
  cual al cliente.
- La manija se mueve en la respuesta: el servicio no se queda con ella. Si
  la respuesta no sale, la manija se cierra y el núcleo suelta el aparato
  (y avisa `SOLTADO`).

Los avisos a un suscriptor lento se guardan en su buzón y salen cuando hay lugar; solo se le quita si cierra o si su buzón está en el tope. ([E-288](../errores/E-288.md); 2026-12-23, escrito, sin probar en la máquina real).

## Se toca libremente
- Los prefijos de `prefijo_clase` mientras no se hayan dado nombres a
  programas que los guarden.
- `MAX_ENTRADAS_RESPUESTA` (cabe en un mensaje de canal).
- Los textos de los fallos.

## No tocar sin revisar
- `main.rs#obtener`: la regla del grupo (aflojarla deja a dos manejadores
  hacerse DMA entre sí; el dueño que compara es el de la conexión raíz
  (`Conexion::dueno`), no la clave de la conexión) y que el almacenamiento solo se entregue a la pieza
  del disco: quien lo recibe puede escribir en los discos.
- `lib.rs#rutas` y `nombres`: la forma del nombre estable.
- Las disposiciones de `Peticion`, `Respuesta`, `EntradaAparato` y
  `EventoAparato` (tamaños comprobados al compilar): las comparten el
  servicio y sus clientes.

## Dónde tener más cuidado
- **Los índices de `AparatoEnumerar` se corren** cuando algo sale del registro
  del núcleo: por eso la lista se relee después de cada salida. Lo leído puede
  ir por delante de los avisos pendientes; aplicarlos de nuevo no la cambia, y
  un `RETIRADO` con otros identificadores que los de la entrada se ignora.
- **Un `PEDIDO_EXPULSION` lo tiene que atender quien tiene la manija**: el
  servicio solo lo reenvía. Si no la suelta, la expulsión se cancela.
- **Los aparatos del ACPI se enumeran una vez**: uno que aparece después no sale en la lista.
- **El dueño para el núcleo es el servicio.** `ENTREGADO` dice el proceso del
  servicio, no el del cliente que recibió la manija; el cliente se anota en
  `duenos` del servicio.
- **Un solo hilo.** Una petición lenta (por ejemplo `AparatoObtener` que
  reinicia la función) frena a los demás clientes mientras dura.
- **El servicio [usb](usb.md) es cliente.** Pide por una sola conexión todos
  los controladores xHCI; si dos comparten grupo de aislamiento, la regla del
  grupo los deja en esa misma conexión. Mientras el servicio USB tiene un
  controlador, el núcleo lo ve entregado al servicio del administrador.
- **`CONECTAR_MISMO_DUENO` no verifica quién la pide.** Cualquier cliente puede
  abrir una conexión del mismo dueño y dársela a otro proceso, que entonces
  compartiría el grupo con el primero. La regla confía en que solo el
  [anfitrion](anfitrion.md) la usa y no entrega esas conexiones fuera de su
  proceso.
- **Suscriptor lento.** Si su canal se llena, deja de estar suscrito sin
  aviso; tiene que volver a suscribirse y leer la lista.

## Pruebas
Sección «administrador de aparatos» de `inicio` (declaración
[inicio](inicio.md)): lanza el servicio, se suscribe a los avisos del núcleo,
compara la lista del servicio con `AparatoEnumerar`, comprueba que nombres y
rutas son únicos y estables (dos lecturas, otra conexión, cálculo propio),
se suscribe al servicio, comprueba la política (el almacenamiento figura en la
lista, libre y sin negarse: lo pide después el servicio de disco, sección
«discos AHCI»; puente del anfitrión negado por el núcleo, nombre inexistente
`NoEncontrado`).
La prueba de aparatos pide su aparato por el servicio, y después se
comprueban los avisos `ENTREGADO` y `SOLTADO` del núcleo (generaciones
seguidas, proceso del servicio) y del servicio (con el nombre).
