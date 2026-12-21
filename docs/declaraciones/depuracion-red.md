---
id: depuracion-red
tipo: declaracion
capa: pieza
codigo: usuario/depuracion-red
depende_de: [comun, biblioteca, red, depurador, llamadas, programas]
decisiones: [D-011, D-021, D-029, D-031, D-035]
errores: [E-041, E-044]
zonas_protegidas:
  - ruta: usuario/depuracion-red/src/protocolo.rs
    huella: ""
    motivo: "El protocolo de paquetes numerados y autenticados sobre UDP: magia, versión, tipos, cabecera en orden de red, contador, etiqueta, saludo con Nc y Ns, claves por sentido, ventana, acuse acumulado y reenvío. Lo comparten este programa y la herramienta puente-depuracion (que incluye el mismo archivo); un cambio que no suba VERSION deja a un lado hablando otro idioma sin que nada lo note, un error en el acuse o el reenvío hace que gdb pierda bytes, y un error en la autenticación vuelve a abrir el depurador del núcleo a cualquiera en la red (E-044)."
  - ruta: usuario/depuracion-red/src/autenticacion.rs
    huella: ""
    motivo: "SHA-256, HMAC-SHA-256, comparación en tiempo constante y ventana contra repeticiones, escritos en el proyecto. De ellos depende que nadie sin la clave hable con el depurador del núcleo (E-044); se comprueban con los vectores de FIPS 180-2 y RFC 4231 en inicio."
---

# depuracion-red

Depuración del núcleo por red (`usuario/depuracion-red`, crate
`depuracion-red`, programa `DEPURACION-RED.ELF` del paquete de arranque). Toma
el transporte del [depurador](depurador.md) del núcleo y lo expone por UDP
con el servicio [red](red.md), para que gdb (o el monitor) llegue al núcleo
sin cable serie, **solo si el usuario lo encendió** con la opción de arranque
del núcleo `depuracion_red=<clave>`, y con cada datagrama autenticado con esa
clave. Del otro lado, en la computadora con Arch, está la herramienta
[puente-depuracion](puente-depuracion.md). Hecho en modo usuario
y sin código de nadie ([D-011](../decisiones/D-011.md),
[D-021](../decisiones/D-021.md)). Investigación:
[I-030](../investigacion/externa/I-030.md).

## Qué hace y qué promete

### Arranque
Lo lanza `inicio` con `biblioteca::lanzar` después de la sección de red. Su
mensaje inicial (`depuracion_red::entrega`) trae:
- `red` (`papel::CANAL`): una conexión con el servicio `red`
  (`Cliente::conectar_canal`). Obligatoria.
- `depuracion` (`papel::RECURSO`, índice `TipoRecurso::Depuracion`): el
  recurso con que se conecta al depurador. Obligatorio.
- `estado` (`papel::CANAL`, opcional): por él avisa **una sola vez**, con
  `mensaje_estado(error, puerto)` (8 bytes), si quedó listo (error 0 y el
  puerto) o qué lo impidió (el número de `Error`).

Al arrancar pide el transporte **por la red**: `DepuracionConectar` con el
protocolo de gdb y el bit `modo_depurador::RED`
(`Recurso::depuracion_conectar_red`).
- **Sin la opción de arranque `depuracion_red=<clave>`** (o con una clave
  que el núcleo no aceptó) el núcleo se niega con `NoEncontrado` y no queda
  nada conectado. El programa escribe en pantalla que la depuración por red
  está apagada y que no abre el puerto, avisa por `estado` con
  `NoEncontrado` y puerto 0, y termina con 0. Es lo que hace un Linux normal:
  no expone su depurador del núcleo por la red si nadie lo pidió.
- **Con la opción**, el núcleo le entrega la clave (de 16 a 64 bytes) junto
  con el transporte, y el programa abre con `abrir_udp` el puerto
  `protocolo::PUERTO` = **20054** sin interfaz (recibe de cualquiera que
  tenga dirección: la Ethernet integrada o la del teléfono por RNDIS); pero
  solo atiende datagramas autenticados con la clave.

La conexión con `red` la pide `inicio` al servicio (`Prueba::conectar_canal`
de su sección de red), igual que para los demás clientes: sirve esté `red`
en su propio proceso o dentro del `anfitrion`. Si algo falta o falla,
escribe en la pantalla qué y por qué (D-035), lo avisa por `estado` y
termina con `-(Error)`. Si todo sale bien escribe una línea con el puerto y
el largo de la clave. **La clave no se escribe nunca** en pantalla ni en
ningún otro lado.

### Funcionamiento
Un solo hilo, en un bucle:
1. **Intercambio con el núcleo** (`DepuracionIntercambiar`): entrega los
   bytes de gdb que esperan y saca los que el depurador tiene para gdb;
   repite mientras haya más. Después de recibir bytes de gdb, el primer
   intercambio espera hasta 20 ms la respuesta. **Llama al menos cada 50 ms
   aunque no haya nada**: es la señal de vida del transporte (sin ella, una
   parada parcial vuelve al serie a los 3 s).
2. **Envío** de lo que toca por el protocolo (paquetes nuevos en la ventana,
   reenvíos vencidos, acuses) al par de la sesión.
3. **Espera** con `ObjetoEsperarVarios` sobre el socket (`LEGIBLE`,
   `PAR_CERRADO`) y el transporte (`LEGIBLE`), hasta el latido de 50 ms o el
   próximo reenvío.
4. **Lectura** de todos los datagramas que llegaron.

Sesiones (protocolo en `protocolo.rs`, ver abajo):
- Todo datagrama se mira primero solo para elegir con qué clave verificarlo;
  nada de lo que dice cuenta hasta que su etiqueta HMAC-SHA-256 verifica.
- Un `HOLA` que verifica con la clave queda como **saludo sin confirmar**
  (hasta 4 a la vez; el más viejo sale primero) y se contesta `HOLA_OK` con
  un Ns nuevo del núcleo (`AzarObtener`). Un `HOLA` repetido del mismo
  saludo (mismo Nc) recibe el mismo `HOLA_OK`.
- La **sesión actual no cambia** hasta que un saludo se confirma: su primer
  `DATOS` o `ACUSE` que verifica con la clave de la sesión. Entonces
  reemplaza a la anterior (se dice en pantalla) y se descartan los bytes de
  la vieja que el núcleo no había tomado. Un tercero sin la clave no puede
  ni abrir una sesión ni cortar la de otro.
- `DATOS`, `ACUSE` y `ADIOS` se aceptan solo del par y de la sesión
  actuales, con la etiqueta de la clave de su sentido y un contador no visto
  (`Extremo::recibir`); `ADIOS` del par termina la sesión. Los rechazados
  (etiqueta, repetición) se cuentan y se muestran en pantalla: el primero y
  uno de cada cien. Lo que no es de ninguna sesión se cuenta y se ignora.
- Si el par deja de contestar (`MAX_REENVIOS` vueltas sin avance), la sesión
  termina y se dice en pantalla con sus cuentas.
- **Sin sesión**, lo que sale del depurador se descarta (al conectarse, gdb
  pide el estado de nuevo).
- Si el núcleo suelta el transporte (`ParCerrado` o `EstadoIncorrecto`) o el
  socket se cierra, escribe por qué y termina; al terminar, su manija del
  transporte se cierra y el núcleo lo desconecta.

### Protocolo sobre UDP (`protocolo.rs`, versión 2)
Lo que dice el comentario del módulo, en resumen: datagramas con cabecera de
32 bytes en orden de red (magia `NVDR`, versión 2, tipo, sesión, secuencia,
acuse, largo, contador de 64 bits), hasta 480 bytes de carga y una etiqueta
HMAC-SHA-256 de 32 bytes de todo lo anterior (20 + 8 + 32 + 480 + 32 = 572:
cabe sin fragmentar en una MTU de 576); tipos `HOLA` (1), `HOLA_OK` (2),
`DATOS` (3), `ACUSE` (4), `ADIOS` (5).

Autenticación:
- `HOLA` (carga: Nc, 16 bytes al azar del puente) y `HOLA_OK` (carga:
  Nc ‖ Ns) van con la clave de la opción. El puente solo acepta el
  `HOLA_OK` que trae su Nc.
- Claves de la sesión, una por sentido: HMAC(clave, rótulo del sentido ‖
  sesión ‖ Nc ‖ Ns) (`claves_de_sesion`). `DATOS`, `ACUSE` y `ADIOS` van con
  la de su sentido: un datagrama grabado de otra sesión no verifica (otro
  Ns) y uno devuelto a quien lo mandó tampoco (otra clave).
- Contra repeticiones: cada lado numera sus datagramas desde 1 (también los
  reenvíos, que salen con contador nuevo); el que recibe acepta cada
  contador una sola vez, aunque lleguen en desorden, mientras no quede más
  de 64 atrás del mayor visto (`VentanaRepeticion`, como la de IPsec). El
  contador solo se anota si la etiqueta verificó.
- La etiqueta se compara en tiempo constante (`autenticacion::iguales`).
- SHA-256 y HMAC están escritos en el proyecto (`autenticacion.rs`), sin
  bibliotecas de fuera; los incluye tal cual la herramienta.

Entrega sin pérdidas: cada sentido numera sus paquetes de datos desde 0;
hasta 32 sin acuse; el receptor guarda los que llegan adelantados dentro
de esa ventana, entrega en orden y contesta con su acuse acumulado (en un
`ACUSE` o dentro de sus `DATOS`); si el más viejo sin acuse no se confirma
en 200 ms se reenvía solo ese, con la espera duplicándose hasta 2 s
(reenviar toda la ventana y tirar los adelantados dejaba que una pérdida
fija en la misma posición del lote se llevara el mismo paquete en cada
vuelta: [E-050](../errores/E-050.md)); tras 20 vueltas sin
avance la sesión se da por perdida. El tipo `Extremo` no sabe de sockets ni
de relojes: lo usan igual este programa y la herramienta.

### Por USB
Es el mismo programa y el mismo puerto: el teléfono por USB (RNDIS) es una
interfaz más del servicio `red` (declaración [red](red.md)). Que la
computadora con Arch llegue a la dirección que el teléfono da a Nuvarok
depende del teléfono ([I-030](../investigacion/externa/I-030.md) §5).

## Se toca libremente
- Los textos de la pantalla.
- `LATIDO` (siempre bien por debajo de los 3 s de la señal de vida del
  núcleo), `ESPERA_RESPUESTA_NS` y `MAX_HACIA_NUCLEO`.

## No tocar sin revisar
- `protocolo.rs` y `autenticacion.rs`: ver las zonas protegidas. Si cambia
  el formato, sube `VERSION` y se recompila la herramienta.
- Que sin la opción no se abra el puerto: el programa pide el transporte
  con `modo_depurador::RED` **antes** de abrir el socket, y con
  `NoEncontrado` termina sin abrirlo.

## Dónde tener más cuidado
- **El latido es la vida del transporte.** Un cambio que deje al bucle
  bloqueado más de 3 s (una espera larga del servicio `red`, por ejemplo)
  hace que toda parada parcial vuelva al serie.
- **Un solo gdb a la vez**: el último saludo confirmado gana; un segundo
  puente con la clave le quita la sesión al primero.
- **La clave es todo** (E-044): quien la tenga puede leer y escribir la
  memoria del núcleo. Está en claro en el archivo de opciones del volumen de
  arranque y en la línea de opciones que guarda el núcleo (y por eso en un
  volcado de fallo). Nunca se escribe en la pantalla, el registro ni el
  estado.
- **Sin cifrado**: los datagramas van autenticados, no cifrados. Quien vea
  la red ve lo que gdb lee y escribe (memoria y registros del núcleo), pero
  no puede cambiarlo ni repetirlo.
- **No se probó todavía en la máquina real**: la máquina de César no tiene
  cable en la Ethernet y la red por el teléfono (RNDIS) tampoco se probó.

## Pruebas
Sección «depuración por red» de `inicio` (declaración [inicio](inicio.md)):
el candado de la red (sin la opción, `DepuracionConectar` con `RED` da
`NoEncontrado` y no deja nada conectado; con ella, una clave de largo
válido); SHA-256 y HMAC-SHA-256 contra los vectores de FIPS 180-2 y
RFC 4231 y la ventana contra repeticiones; el protocolo en el mismo proceso
con pérdidas, repeticiones y desorden simulados y sus rechazos (formato,
otra clave, un bit cambiado en cada parte, repetición, reflejo, sesión
anterior, contador fuera de la ventana, saludos ajenos); y el lanzamiento:
sin la opción, el aviso de apagado y el puerto UDP 20054 y el transporte
libres; con ella, aviso de listo por `estado`, el transporte suyo
(`YaExiste` para otro), el puerto UDP suyo (`PuertoOcupado`) y el proceso
vivo. La prueba con gdb de verdad la describe la declaración
[depurador](depurador.md).

Fecha de esta declaración: 2026-12-20.
