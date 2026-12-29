---
id: entrada
tipo: declaracion
capa: pieza
codigo: usuario/entrada
depende_de: [comun, biblioteca, administrador, controlador, catalogo, usb, archivos-cliente]
decisiones: [D-011, D-021, D-029, D-035, D-045, D-061]
errores: [E-430, E-433]
zonas_protegidas:
  - ruta: usuario/entrada/src/servicio.rs#basica_completa
    huella: ""
    motivo: "Solo con los avisos de `usb` recibidos (o sin `usb` y con aparatos propios) se da la vista básica. Aflojarlo deja a la consola y al escritorio escuchando un flujo que no trae el teclado USB."
  - ruta: usuario/entrada/src/servicio.rs#evento_usb
    huella: ""
    motivo: "Todo aviso de `usb` sale por la vista básica: teclas y conexiones como llegan, y el ratón igual salvo que se pida otra velocidad o haya un botón apretado en otro aparato. Es el camino del teclado y el ratón USB."
---

# entrada

Servicio de entrada (`usuario/entrada`, programa `entrada.elf`, canal
`entrada`): junta todo teclado, ratón, panel, pantalla táctil, lápiz, mando y
volante en un solo flujo. Sus aparatos propios los manejan módulos de la familia
`entrada` (`controlador::familias::entrada`, que define el trait); los de USB que
maneja [usb](usb.md) por sí mismo le llegan como suscriptor de `usb`. Los mandos a
distancia de los sintonizadores los publica [camara](camara.md) y los toma
[ctl-entrada-remoto](ctl-entrada-remoto.md).
Las luces de un teclado que maneja `usb` se encienden pidiéndoselo a `usb`, que dice cuáles tiene.
Lo corre [anfitrion](anfitrion.md) o su programa propio; lo lanza
[inicio](inicio.md) después de `usb`. Investigación:
[I-082](../investigacion/externa/I-082.md).

## Qué hace y qué promete
- Luces: `ZONAS_DE_COLOR` (114) da las zonas de un aparato y `COLOR` (113) pone una
  (valor = zona, extra = 0x00RRGGBB). Hoy, teclados y ratones Razer y los Logitech con HID++
  2.0; desde la consola, `entrada color <aparato> <zona> <rrggbb>` (las zonas desde 1).

### Dos vistas por el mismo canal
- **Básica**: el protocolo de `usb` (`SUSCRIBIR` y `CONECTAR`, mismos
  `EventoUsb`), así que un cliente la usa con `usb::Cliente`. Teclas con estado,
  modificadores y repetición (500 ms y luego cada 33 ms), bloqueos comunes a los
  teclados de módulos, punteros ya acelerados, gestos de panel hechos ratón,
  rueda en dientes. Un puntero absoluto llega como `tipo_basico::ABSOLUTO` (101),
  de 0 a 65535. Se niega (`NoSoportado`) mientras no pueda traer todo.
- **Completa** (`entrada::Cliente`): lista de aparatos con capacidades, todos los
  sucesos sin traducir (contactos, lápiz, ejes y botones de mando,
  interruptores, batería), apariciones e idas, gestos de tres o más dedos y
  pellizco, vibración, efectos de fuerza, luces, ajustes, despertar,
  configuración e informe. Formatos en `red.rs`.
- Al que se le llena el canal se le suelta, como hace `usb`. Si se pierde la
  suscripción a `usb` se rehace y se avisa `RESINCRONIZADO`; si no se puede, se
  cierran las básicas y cada cliente vuelve a `usb`.

### Gestos y puntero (`gestos.rs`, `puntero.rs`)
Toque de uno, dos y tres dedos; tocar y arrastrar; doble toque; desplazamiento
con dos dedos e inercia; pellizco; deslizar con tres o más; zonas del clickpad
(franja inferior del 15 %: medio entre 42 y 58 %, derecho a partir de 58 %) o
clic por número de dedos; rechazo de palma (confianza, tamaño mayor de 25 mm,
bordes); quietud de 500 ms mientras se escribe. Aceleración adaptativa del panel
(12 cuentas por mm); la del ratón solo si se pide: con la configuración de
partida los números del ratón pasan sin cambios. En una pantalla táctil un dedo
es el puntero con botón izquierdo y dos desplazan; la punta del lápiz es el
izquierdo y sus botones, derecho y medio.

### Configuración (`config.rs`)
Líneas `clave=valor`: `raton.aceleracion`, `raton.velocidad` (100 a 5000),
`panel.aceleracion`, `panel.velocidad`, `panel.toque`, `panel.arrastre`,
`panel.dos_dedos`, `panel.natural`, `panel.inercia`, `panel.palma`,
`panel.escribiendo`, `panel.clic=zonas|dedos`, `volante.giro` (`no`, o de 40 a 2530 grados: se
pone a cada volante al llegar y al cambiarlo).

### Lo que sobrevive al reinicio (`recuerdo.rs`)
Escrito el 2026-12-28, sin compilar ni probar. [sistema](sistema.md) le da al levantar, con el
disco montado, una conexión con `archivos` (`ALMACEN`, 115; solo se acepta la primera, así que
ningún programa puede cambiar dónde se guarda). En `/sistema/entrada/ajustes` (`0o600`) queda lo
que alguien fijó: las claves de `CONFIGURAR` y, por aparato de módulo, resolución, frecuencia,
superficie, botones, giro, embrague, color por zona, ganancia de fuerza y despertar. Un aparato
se reconoce por fabricante, producto, conexión y nombre (dos iguales comparten). Se aplica al
leerlo, al llegar o reconectarse el aparato y al despertar; un `volante.giro` para todos olvida
el de cada volante. Las luces de bloqueo no se guardan: son estado. Lo que se cambia sigue
pudiéndolo quien ya tenía el canal; ahora además dura. Lee y escribe otro hilo
([archivos-cliente](archivos-cliente.md)), para que el servicio no espere al disco, y si se
juntan varios cambios escribe solo lo último; antes de
dormir se espera 1 s a lo pendiente.

### Ajustes de un aparato y la orden `entrada`
`AJUSTAR` lleva resolución, emparejar (segundos; 0 lo corta), desemparejar, giro de un volante y
embrague de una rueda SmartShift. Un receptor que empareja se ve como un aparato de clase
`RECEPTOR`. El [interprete](interprete.md) tiene la orden `entrada`: lista aparatos y
configuración, empareja, desempareja, ajusta giro y embrague y cambia la configuración. El canal
del servicio se lo da [sistema](sistema.md) con `sesion::ENTRADA`.

### Fallos y energía
Un controlador que deja de contestar o no vuelve tras dormir se suelta y se
vuelve a pedir al [administrador](administrador.md). Antes de irse un aparato se
sueltan sus teclas y botones; también al suspender. Los fallos van a la consola y
al diario, que sale entero en `INFORME` (D-035).

## Cómo se agrega un aparato de entrada
1. **Si habla HID** (USB o I²C) no hace falta nada: lo dice su descriptor.
2. Si es HID pero marca mal algo, una línea en `hid::rarezas` (o en las rarezas
   del transporte I²C).
3. Si es un panel PS/2 con protocolo propio: una función `ps2::Detectar` y su
   `ps2::Protocolo`, puesta en la lista `PROPIOS` de
   [ctl-entrada-i8042](ctl-entrada-i8042.md) (biblioteca [ps2](ps2.md)). Un panel
   o pantalla que no sea HID usa la biblioteca [tactil](tactil.md).
4. Si habla otra cosa (SPI, SMBus, serie, un protocolo de fabricante, Bluetooth):
   un módulo nuevo en `usuario/controladores/entrada/<nombre>` con
   `controlador::modulo!{ familia: Entrada, reglas, … }`, que implementa `Comun`
   y `ControladorEntrada`: dice sus aparatos (`InfoAparato` con clase y
   capacidades), y en `atender`/`vencer` pone `Suceso`s en crudo. No hace
   gestos, aceleración ni repetición: eso es del servicio. No se toca el
   servicio. Un receptor con varios aparatos los da con números distintos y
   avisa en `Cambios::aparatos` cuando cambian.
5. Si es HID con formato propio: un `hid::Protocolo` corrido por `hid::Dispositivo`, sobre lo que
   dé `hid::abrir` (USB o Bluetooth).
6. Si el aparato es HID sobre otro transporte: implementar `hid::Transporte` y
   llamar a `ControladorHid::arrancar` ([hid](hid.md)).

## Se toca libremente
Los umbrales de gestos, la curva de aceleración, los textos y el informe.

## No tocar sin revisar
- Las dos zonas de arriba.
- La disposición de `red.rs`: la comparten el servicio y sus clientes.

## Dónde tener más cuidado
- `usb` suelta al suscriptor lento: el servicio no puede bloquearse; todo envío
  va por `Buzon`. Un módulo que espera en `reanudar` detiene a todos.
- Los identificadores de aparato de los sucesos básicos de módulos llevan el bit
  30 para no chocar con los de `usb`.
- Si `entrada` llegara a compartir proceso con `usb`, `usb::servir` no atiende
  `Enlaces::clientes` y la conexión entre ambos quedaría sin nadie. Hoy no pasa:
  `entrada` solo toma aparatos que no comparten grupo con el USB.

## Lo que falta
- Vibración y efectos sobre un aparato que maneja `usb` (teclado y ratón de arranque) contestan
  `NoSoportado`.
- Sin disco montado los ajustes duran lo que el servicio. No hay orden para olvidar lo guardado:
  se vuelve a fijar.
- Ningún perfil HID de Bluetooth publica aparatos todavía; los módulos los esperan como
  `AparatoModulo::Otro` con `bus` `bluetooth` y el protocolo de `hid::bluetooth`.
- Los módulos de SMBus no reciben aparatos porque `buses` no los publica.

## Pruebas
`inicio`, sección «entrada»: lanza el servicio y pide `INFORME` y `LISTAR`. No
prueba sucesos: no hay quien toque los aparatos.
