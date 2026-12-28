---
id: bluetooth
tipo: declaracion
capa: pieza
codigo: usuario/bluetooth
depende_de: [comun, biblioteca, administrador, controlador, catalogo, archivos-cliente, bluetooth-pila, cripto, puente-bluetooth, hid, red, sonido]
decisiones: [D-011, D-021, D-029, D-033, D-061]
errores: [E-430]
zonas_protegidas:
  - ruta: usuario/bluetooth/src/servicio.rs#ALMACEN
    huella: ""
    motivo: "Un almacén que funciona no se cambia: si un cliente pudiera cambiarlo, recibiría las claves de todos los aparatos emparejados."
  - ruta: usuario/controlador/src/familias/bluetooth.rs#ControladorBluetooth
    huella: ""
    motivo: "Lo implementa cada módulo de chip; cambiarlo rompe a todos."
---

# bluetooth

## Qué hace y qué promete

`bluetooth.elf` maneja un adaptador y ofrece a los demás programas encender,
buscar, emparejar, confiar, conectar, olvidar, la lista de aparatos y sus
avisos. Lo lanza `inicio` y corre aunque no haya adaptador.

- **Partes**: el servicio (`servicio.rs`), la toma del chip (`adaptador.rs`), los
  vínculos (`almacen.rs`), el protocolo y su cliente (`protocolo.rs`,
  `cliente.rs`, `presentacion.rs`, `objetos.rs`), la caché GATT (`gattcache.rs`)
  y los perfiles (`perfil.rs`, `perfiles/`). Los protocolos viven
  en [bluetooth-pila](bluetooth-pila.md) y el transporte en el módulo del chip
  (familia `bluetooth`).
- **Adaptador**: lo halla el `gestor` de controladores en USB, serie, SDIO o
  PCI. Se usa el primero; los demás quedan de reserva y entran si se retira.
- **Fallos**: una avería se dice a quien escucha; se intenta `recuperar` el chip
  y, si no se puede, se vuelve a tomar. Más de tres averías en dos minutos lo
  dejan suelto hasta apagar y encender. `ESTADO` dice por qué no hay chip.
- **Energía**: al dormir suspende el chip; al despertar lo reanuda y, si perdió
  lo que tenía, lo vuelve a configurar. Apagado, el aparato se suelta.
- **Emparejar**: pregunta el último cliente suscrito, con la capacidad de
  entrada y salida que declaró. Sin suscritos no se acepta nada que haya que
  confirmar. Un emparejamiento que pide el otro solo se admite mientras está
  visible, o si ya estaba emparejado.
- **Vínculos**: `/sistema/bluetooth/vinculos` (0600), reemplazado entero. Lo
  entrega `sistema` al montar el disco; los protege el cifrado del disco si lo
  hay. Sin disco duran lo que dure el arranque. Si lo guardado no se entiende,
  no se pisa.
- **Avisos**: `SUSCRIBIR` es para quien contesta preguntas; `OBSERVAR`, para
  quien solo muestra (la barra del escritorio): no cuenta como alguien a quien
  preguntar ni fija la capacidad.
- **Descubrimiento**: lo hace el servicio, no cada perfil: SDP del aparato
  clásico y servicios GATT del LE, este con caché por aparato emparejado
  (Database Hash y Service Changed).
- **Aparatos para otros servicios**: un perfil los publica en el administrador
  (`ctx.puentes`) y habla con su módulo por los mensajes de
  [puente-bluetooth](puente-bluetooth.md).
- **Interfaz**: la orden `bluetooth` de la consola, la ventana «Bluetooth» y el
  rótulo de la barra del escritorio. Los programas de la sesión piden su
  conexión a `sistema` (canal `bluetooth`).
- **Sonido y red**: `sistema` le entrega conexiones con `sonido` (lo que mandan
  un teléfono o una difusión suena por la salida) y con `red` (la red personal).
- **Configuración** (la aplica `sistema`): `bluetooth.encendido`,
  `bluetooth.nombre` (vacío usa `sistema.nombre`) y `bluetooth.visible`.

## Perfiles

| Perfil (`perfiles/`) | Qué hace |
|---|---|
| `hid.rs` | teclados, ratones y mandos, clásicos (HIDP) y LE (HOGP); cada uno es un aparato de `entrada` con el protocolo de `hid::bluetooth` |
| `audio/` | A2DP fuente y receptor con SBC, AVRCP con volumen absoluto y teclas, HFP 1.8 y HSP 1.2 como auricular o como equipo (CVSD y mSBC); cada aparato es una tarjeta de `sonido` |
| `le_audio/` | LE Audio: BAP cliente, conjuntos coordinados (una tarjeta para dos audífonos), VCP, rol TMAP de difusión, y Auracast emitir y escuchar |
| `objetos/` | OBEX: enviar y recibir (OPP), explorar, bajar, subir y borrar (FTP), agenda (PBAP) y mensajes (MAP) como cliente |
| `pan.rs` | red personal (PAN/BNEP): usar la red de otro o compartir la propia, como interfaz de `red` |
| `bateria.rs` | la carga de los aparatos LE |
| `identidad.rs` | Device ID (SDP) y PnP ID (GATT) del equipo |

Los códecs son propios (`codecs/`): SBC y LC3 (10 ms; 16, 24, 32 y 48 kHz; el
codificador no busca el tono ni detecta ataques). Lo del formato y los valores,
en [I-115](../investigacion/externa/I-115.md).

En LE Audio, el canal izquierdo y el derecho salen de los lugares que declara
cada aparato; los ajustes son los de BAP, el mejor que admitan todos los del
conjunto. El flujo se arma al empezar a sonar o grabar y se suelta tras 2 s sin
uso. Las difusiones se manejan con `bluetooth difusiones` y
`bluetooth difusion …`.

**El disco, fuera del hilo del servicio** (2026-12-28, escrito, sin compilar ni probar;
[E-430](../errores/E-430.md)): el PAN puede servir una carpeta de red. Los vínculos y lo de
los perfiles los lee y escribe `bluetooth-disco`; `ALMACEN` se contesta al llegar lo leído,
y emparejar, confiar y olvidar esperan hasta entonces. Si un vínculo no se pudo guardar, se
avisa a los suscritos. Antes de dormir se espera 1 s a lo pendiente. Cada trabajo y cada
recepción de `objetos` tiene su hilo: la respuesta OBEX sale cuando el disco acaba, así que
el otro aparato espera su turno; lo que pueda juntarse está limitado a 64 KiB por sesión, y
mientras se espera al disco no corre el plazo del otro.

## Cómo se agrega un perfil

1. Un archivo en `usuario/bluetooth/src/perfiles/` que implemente `Perfil`.
2. Una línea en `perfiles::todos`.

`instalar` publica lo que ofrece (registros SDP, servicios GATT, PSM, canales
RFCOMM); la pila lo conserva aunque el chip se reinicie. `servicios` recibe los
registros SDP del aparato y `atributos` sus servicios GATT (puede llamarse dos
veces por conexión): ningún perfil descubre por su cuenta. `suceso` recibe lo
que la pila cuenta y devuelve `true` si era suyo (también la voz pedida y los
canales que abren). `pedir` atiende la operación `PERFIL` de un cliente,
`detalle` agrega una línea a `DETALLE` y `bateria` la de la lista. Lo que deba
saber el usuario va en `Contexto::avisos`; lo que deba durar, en
`Contexto::guardado` (un archivo por nombre junto a los vínculos). Un perfil
con esperas propias las suma al puerto del servicio con `observar` y las atiende
en `listo`.
`perfiles/bateria.rs` es el ejemplo corto y `perfiles/hid.rs` el que publica
aparatos (`Perfil::puente`).

## Cómo se agrega un chip

Un módulo en `usuario/controladores/bluetooth/<nombre>` con familia
`Bluetooth`, sus reglas (fabricante y producto pesan más que la clase genérica)
y sus archivos de firmware en `modulo!`. No toca el servicio.

1. Abre su transporte de `bluetooth-transporte` (`Usb`, `H4`, `TresHilos`,
   `Sdio`); el de PCIe lo escribe el módulo implementando `Enlace`.
2. Entrega a `Adaptador::nuevo` una preparación que corre al arrancar y cada vez
   que se recupera: reiniciar, leer la versión, subir el firmware con el
   transporte parado (`Enlace::enviar` y `esperar`) y devolver el nombre del
   chip y las órdenes de fabricante que van tras cada `HCI_Reset`.
3. `controladores/bluetooth/usb` es el ejemplo más corto.

## Se toca libremente
- Textos, plazos de reintento, lo que muestra `DETALLE`.
- Perfiles nuevos.

## No tocar sin revisar
- `ALMACEN`: solo se acepta mientras no haya almacén que funcione.
- El trait `ControladorBluetooth`: es de todos los módulos.

## Dónde tener más cuidado
- El bucle es de un solo hilo: nada de la pila ni de un perfil puede esperar.
- Las claves del puerto del `gestor` empiezan en 1<<40; las de las conexiones,
  desde 1.
- Toda petición de un cliente se trata como dato no confiable.

## Lo que falta

| Falta | Lo que contesta el código |
|---|---|
| Varios adaptadores a la vez | usa el primero |
| Aviso en pantalla de un emparejamiento pedido por otro aparato con la ventana cerrada | se contesta que no; hay que abrir la ventana o «bluetooth esperar» |
| Despertar el equipo desde un aparato (`despertar_con` sin clave que lo pida) | no despierta |
| Probar los perfiles y LC3 con aparatos reales | — |
| AAC, aptX y LDAC: no hay fuente pública de la que escribirlos | A2DP usa SBC |
| Datos de la canción por AVRCP (título, carátula, posición) | no se ofrecen |
| Ocultar las tramas mSBC perdidas | se oye el hueco |
| Batería de auriculares de Apple (XAPL) | solo la de HFP (`AT+BIEV`) y GATT |
| Contestar o marcar en el teléfono desde la ventana | solo por consola |
| Avisos de mensajes nuevos y enviar mensajes (MAP); OBEX sobre L2CAP (GOEP 2.0) | no se ofrecen |
| Filtros de BNEP | se contesta que no se admiten |
| Huella de la base en el servidor GATT propio | no se ofrece |
| Número de fabricante propio en Device ID | se da 0xFFFF (sin asignar) |
| LE Audio: ser el auricular de un teléfono (servidor de BAP, PACS y ASCS) | no se ofrece |
| LE Audio: control de medios y de llamadas (MCS, TBS), y con ello los roles CG y UMS de TMAP | no se declaran |
| LE Audio: más de dos aparatos por conjunto, y buscar al otro audífono por su RSI | suenan los dos primeros; se conectan a mano |
| LE Audio: el volumen que se cambia en el aparato no llega al sistema | no se refleja |
| LE Audio: tramas de 7,5 ms y 44,1 kHz | solo 10 ms; si el aparato no lo admite no se publica ese punto |
| Difusiones: que otro equipo diga cuál escuchar (BASS) | no se ofrece |
| Difusiones: empezar y parar la búsqueda comparte la del servicio | al terminar la exploración se corta también una búsqueda en curso |

## Pruebas
Ninguna.
