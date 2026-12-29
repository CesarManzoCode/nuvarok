---
id: buses
tipo: declaracion
capa: pieza
codigo: usuario/buses
depende_de: [comun, biblioteca, administrador, controlador, catalogo, anfitrion, aparatos, usbc, wmi, modem, comun-periferico, archivos-cliente]
decisiones: [D-011, D-012, D-017, D-021, D-029, D-031, D-035, D-061]
errores: [E-045, E-314, E-420, E-430, E-432, E-435]
zonas_protegidas:
  - ruta: usuario/buses/src/concesion.rs#puertos
    huella: ""
    motivo: "Qué puertos y memoria del chipset, fuera de los BAR, se conceden a un controlador. Conceder de más deja que un módulo escriba en registros que apagan o dañan la máquina."
  - ruta: usuario/buses/src/sondeo.rs#memorias
    huella: ""
    motivo: "Lee direcciones de un SMBus sin saber qué hay. Solo lecturas y solo las listadas (0x50 a 0x57, sensores de 0x18 a 0x1F y controladores ENE): tocar otras puede cambiar voltajes, proteger memorias o dejar una SPD inservible."
---

# buses

Servicio de los buses del equipo que no son PCI ni USB (`buses.elf`): I²C, SMBus, SPI,
GPIO, serie, SDIO, virtio, VMBus, Xen y los servicios de la máquina anfitriona. Carga sus módulos (familia `buses` de
[controlador](controlador.md)), publica lo que cuelga de cada uno en el
[administrador](administrador.md) y atiende por ellos al AML. Aloja además la familia
`periferico`: puertos serie y paralelo, lectores de tarjetas y de NFC, llaves FIDO y aparatos
sueltos. Investigación: [I-064](../investigacion/externa/I-064.md) y
[I-109](../investigacion/externa/I-109.md).

## Qué hace y qué promete

### Partes
| Archivo | Para qué |
|---|---|
| `servicio` | el bucle: puerto, energía y clientes |
| `familias` | la tabla de lo que aloja (`FAMILIAS`) y el trait `Hospedada` |
| `equipo` | la familia `buses`: sus controladores, con el gestor común |
| `hijos` | encuentra lo que cuelga de cada bus, lo publica y lo entrega |
| `pines` | un controlador GPIO como fuente de interrupciones del núcleo |
| `espacios` | los espacios GeneralPurposeIo y GenericSerialBus del AML |
| `lineas` | las líneas GPIO, para el ACPI, el AML y las interrupciones |
| `sondeo` | memorias SPD, sus sensores y, donde el bus deja escribirles, los controladores de luces de los SMBus ([E-435](../errores/E-435.md)) |
| `paneles` | los paneles que además de PS/2 están en el SMBus, y el nombre del equipo para el 8042 |
| `apple` | los aparatos SPI que Apple describe por `_DSM` |
| `concesion` | los registros del chipset que no están en un BAR |
| `enlace_usbc` | da a `usbc` ([usbc](usbc.md)) sus aparatos |
| `plataforma` | la familia [plataforma](plataforma.md), en su propio hilo |
| `modem` | la familia [modem](modem.md): los módems celulares, en su propio hilo |
| `periferico` | la familia `periferico`: servicio (`mod`, `atender`), protocolo (`codigo`) y cliente (`cliente`, `remoto`) |

### Cuándo corre
Solo si la lista del administrador tiene un aparato que el catálogo da a una de sus
familias (`Cuando::ConAparato` en [anfitrion](anfitrion.md)). Pide los recursos `puertos` y
`memoria-chipset`; sin ellos solo faltan los SMBus que los usan.

### Lo que publica
| De qué | Ruta | Con qué se elige |
|---|---|---|
| aparato del ACPI en I²C, SPI o serie | `i2c:`, `spi:`, `serie:` y su ruta del ACPI (`#1`… las demás conexiones) | `_HID`, `_CID` y `compatible` de su `_DSD` |
| controlador GPIO | `gpio:` y su ruta del ACPI, o la suya | `gpio/controlador` |
| puerto serie sin nada | `serie:<controlador>/<lugar>` | `serie/puerto` |
| función SDIO, virtio, VMBus | `sdio:`, `virtio:`, `vmbus:` | sus identificadores (en SDIO, con el número de función) |
| aparato de Xen (`Ofrecido::Xen`) | `xen:<controlador>/<lugar>` | `xen/<tipo>` |
| servicio del anfitrión (`Ofrecido::Anfitrion`) | `anfitrion:<controlador>/<lugar>` | `anfitrion/<tipo>` |
| memoria SPD | `i2c:<controlador>/<lugar>/<dirección>` | `i2c/spd5118`, `i2c/ee1004`, `i2c/spd` |
| sensor de una DDR3 o DDR4, y luces ENE, del SMBus del chipset | igual | `i2c/jc42`, `i2c/ene-rgb` |

- A un HID por I²C se le lee el descriptor de informes antes de publicarlo, para elegir su módulo
  también por el uso de sus colecciones.
- De los paneles y del equipo publica además lo que necesita el 8042: el relevo del
  panel que halla en el SMBus (solo lee; el paso de PS/2 a SMBus lo hace
  [ctl-entrada-i8042](ctl-entrada-i8042.md)) y el nombre del equipo según su SMBIOS.
- La dirección, la velocidad, la selección y el modo salen del `_CRS`; un cliente solo
  habla con su aparato. Su manija del ACPI va con él, y se enciende (D0) al abrirlo.
- Se esperan los controladores que nombra `_DEP`, si todavía pueden llegar, hasta 30 s.
- Al irse un controlador se retira lo suyo; sus clientes reciben `Ausente`.

### Al AML
- GPIO: lee y escribe líneas. Una que ya interrumpe se comparte, no se reconfigura.
- Bus serie: los diez protocolos de `AccessAttrib` en I²C; en SPI y serie, solo los
  crudos. Un fallo del aparato va en el estado del búfer, como espera el AML.

### Suspensión
Al dormir se espera, hasta 2 s, a que los clientes digan que están quietos; duermen los
controladores y los GPIO al final. Al despertar, al revés. Uno que no se reanuda se
suelta y se vuelve a pedir.

### Concesión
Un controlador PCI que en el catálogo figura también como `pci-puertos/vvvv:dddd` recibe
`AparatoModulo::Otro` con un `PciConcedido`. Se conceden: 0xCD6 (2 puertos), un bloque
de 9 puertos desde 0x400 fuera de la configuración PCI, y 4 KiB en 0xFED80000. El par 0xCD6 no se
entrega en crudo: se usa por `Concesion::indexado`, con un cerrojo común del servicio (lo comparten
el SMBus y el vigilante). El recurso de
puertos se copia: cada puerto se habilita una vez y se cuenta quién lo usa.

La familia `plataforma` publica además lo que no declara ningún bus: Super I/O, WDAT, el TCO
de AMD o de Intel, el BMC que solo dice SMBIOS (el de SSIF, como aparato del SMBus) y la
temperatura y energía de Intel, cada uno con solo sus
puertos y páginas. El sondeo no toca las direcciones que el ACPI ya reclama en ese bus.

### Órdenes
`Cliente::estado()` y `Cliente::orden("<familia> <orden>")`: `buses lista`,
`buses diario <controlador>`, `buses recuperar <controlador>`; las de `usbc` las lista
`usbc ayuda` y las de `plataforma`, `plataforma ayuda`.

`Cliente::conectar_familia(nombre)` da una conexión propia con una familia que tenga
protocolo (hoy `plataforma`).

### Periféricos
- Sus controladores son módulos `ctl-periferico-*`; cada uno ofrece funciones de una clase
  (trait en `controlador::familias::periferico`). Una función se llama por su clase y un número
  (`serie0`, `tarjetas0`, `nfc0`, `fido0`), el mismo para el mismo lugar mientras dure el
  servicio.
- `periferico::Cliente` lista, abre y avisa apariciones y retiros. Lo abierto implementa el
  mismo trait que en el módulo, así que `tarjetas`, `nfc` y `fido2` sirven sobre él.
- Cada función la tiene un programa a la vez, con su hilo en el servicio; al cerrarse el canal
  queda libre. El canal atiende una operación a la vez: las esperas van por tramos.
- Permisos del usuario: `periferico negar <clase|nombre|aparato>` impide abrir. Lo negado se
  guarda en `/sistema/periferico/negados` (una función se anota por su sitio, la ruta del
  aparato y su lugar, que no cambia entre arranques): se escribe entero aparte, se lleva al
  medio y se renombra. La conexión con `archivos` la da `sistema` con la operación `ALMACEN`
  y el nombre `periferico`, al levantar con el disco montado; sin ella vale hasta apagar, y se
  dice.
- Una conexión limitada (`Cliente::limitada`) solo lista, abre, cancela y se suscribe a sus
  clases; no usa órdenes ni `ALMACEN`. La primera conexión, sin límite, la tiene `sistema`:
  `CANAL` `sesion::BUSES` la da limitada a cualquier programa, y `sesion::BUSES_ENTERO`
  entera solo con el super sudo de la sesión ([E-420](../errores/E-420.md)).
- Una conexión puede llevar una marca (`=N` en `CONECTAR`), que heredan las que salen de
  ella. `REVOCAR` cierra las de una marca, también las de las familias; no lo pide una
  limitada ni una marcada, y una marcada no usa `ALMACEN`. `CONECTAR_FAMILIA` marcada o con
  `limitada` solo vale para la familia que lo sabe hacer (`conectar_con`: hoy `modem`); las
  demás contestan `NoSoportado`.
- Las llaves FIDO avisan sus KEEPALIVE; `cancelar` va por otra conexión.
- Ni `periferico` ni Thunderbolt ni los módems esperan al disco en su hilo (2026-12-28,
  escrito, sin compilar ni probar; [archivos-cliente](archivos-cliente.md),
  [E-430](../errores/E-430.md)). Hasta que llega lo leído, abrir, listar, negar y permitir
  esperan sin detener a las demás familias. `negar` y `permitir` se contestan cuando lo
  negado está en el disco. Antes de dormir se espera 1 s a lo pendiente.
- Thunderbolt recibe su almacén igual (`ALMACEN` con el nombre `thunderbolt`, 2026-12-28,
  escrito, sin compilar ni probar): [usb4](usb4.md).

### Órdenes de los periféricos
`periferico lista`, `negar`, `permitir`, `cancelar <nombre>`, `diario <nombre>`. Desde el
intérprete, `negar`, `permitir` y `diario` piden el super sudo; `lista` y `cancelar` no.

### Cómo se agrega una familia
Un archivo con un tipo que implemente `Hospedada` (y `conectar` si tiene protocolo), su línea
en `FAMILIAS` y su nombre en `familias` del manejador `buses` de `anfitrion`. Thunderbolt va en `thunderbolt.rs`.

`CONECTAR_HUELLA` (solo por la primera conexión) da la conexión con `plataforma` que maneja
huellas ([plataforma](plataforma.md)).

## Se toca libremente
Textos, órdenes, plazos y las familias alojadas.

## No tocar sin revisar
Las dos zonas protegidas.

## Dónde tener más cuidado
- El hilo principal atiende interrupciones: lo que espera (AML, administrador, bus) va en
  otro hilo.
- Los módulos de `buses` quedan cargados para siempre: sus objetos viven en otros hilos.
- La copia de la manija del ACPI de un controlador que no arrancó se suelta enseguida: si
  no, el intento siguiente recibe `Ocupado`.

### Lo concedido a puertos
El aparato PCI que se entrega con `pci-puertos` lleva además su recurso de puertos.

### Lo que falta
- Nada se compiló ni se probó.
- Un aparato del ACPI que aparece después del arranque no se ve: el administrador los
  enumera una vez.
- Un `GpioInt` que debe despertar al sistema interrumpe, pero no despierta: `LineaGpio` no
  lo tiene.
- El espacio SMBus del AML (0x04): nadie lo atiende.
- SPI de tres hilos, y serie con paridad de marca o espacio o con parada y media:
  `NoSoportado`.
- El módulo de una función PCI no recibe su aparato del ACPI: el I²C de LPSS por PCI usa
  tiempos de perfil.
- Al cerrar un aparato no se apaga: queda en D0.
- PEC por un aparato publicado: `NoSoportado`.
- Periféricos: negar no quita la función a quien ya la tiene abierta.
- Periféricos: con el super sudo levantado, cualquier programa de la sesión puede pedir la
  conexión entera, como con lo demás que abre el super sudo.

## Pruebas
Ninguna propia. Al arrancar, `inicio` lo lanza si hay un aparato para él.
