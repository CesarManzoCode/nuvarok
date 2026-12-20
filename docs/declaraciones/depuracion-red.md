---
id: depuracion-red
tipo: declaracion
capa: pieza
codigo: usuario/depuracion-red
depende_de: [comun, biblioteca, red, depurador, llamadas, programas]
decisiones: [D-011, D-021, D-029, D-031, D-035]
errores: [E-041]
zonas_protegidas:
  - ruta: usuario/depuracion-red/src/protocolo.rs
    huella: ""
    motivo: "El protocolo de paquetes numerados sobre UDP: magia, versión, tipos, cabecera en orden de red, ventana, acuse acumulado y reenvío. Lo comparten este programa y la herramienta puente-depuracion (que incluye el mismo archivo); un cambio que no suba VERSION deja a un lado hablando otro idioma sin que nada lo note, y un error en el acuse o el reenvío hace que gdb pierda bytes."
---

# depuracion-red

Depuración del núcleo por red (`usuario/depuracion-red`, crate
`depuracion-red`, programa `DEPURACION-RED.ELF` del paquete de arranque). Toma
el transporte del [depurador](depurador.md) del núcleo y lo expone por UDP
con el servicio [red](red.md), para que gdb (o el monitor) llegue al núcleo
sin cable serie. Del otro lado, en la computadora con Arch, está la
herramienta [puente-depuracion](puente-depuracion.md). Hecho en modo usuario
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

Al arrancar: `DepuracionConectar` con el protocolo de gdb y `abrir_udp` del
puerto `protocolo::PUERTO` = **20054** sin interfaz (recibe de cualquiera que
tenga dirección: la Ethernet integrada o la del teléfono por RNDIS). Si algo
falta o falla, escribe en la pantalla qué y por qué (D-035), lo avisa por
`estado` y termina con `-(Error)`. Si todo sale bien escribe una línea con el
puerto.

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
- Un `HOLA` de cualquier dirección abre una sesión con esa dirección y ese
  número (si ya había otra, se reemplaza y se dice en pantalla); se contesta
  `HOLA_OK`. Un `HOLA` repetido de la misma sesión solo se vuelve a
  contestar.
- `DATOS` y `ACUSE` se aceptan solo del par y de la sesión actuales;
  `ADIOS` del par termina la sesión. Lo demás se cuenta y se ignora.
- Si el par deja de contestar (`MAX_REENVIOS` vueltas sin avance), la sesión
  termina y se dice en pantalla con sus cuentas.
- **Sin sesión**, lo que sale del depurador se descarta (al conectarse, gdb
  pide el estado de nuevo). Una sesión nueva descarta los bytes de la vieja
  que el núcleo no había tomado.
- Si el núcleo suelta el transporte (`ParCerrado` o `EstadoIncorrecto`) o el
  socket se cierra, escribe por qué y termina; al terminar, su manija del
  transporte se cierra y el núcleo lo desconecta.

### Protocolo sobre UDP (`protocolo.rs`)
Lo que dice el comentario del módulo, en resumen: datagramas con cabecera de
24 bytes en orden de red (magia `NVDR`, versión 1, tipo, sesión, secuencia,
acuse, largo) y hasta 512 bytes de carga; tipos `HOLA` (1), `HOLA_OK` (2),
`DATOS` (3), `ACUSE` (4), `ADIOS` (5). Cada sentido numera sus paquetes de
datos desde 0; hasta 32 sin acuse; el receptor acepta solo el esperado, en
orden, y contesta con su acuse acumulado (en un `ACUSE` o dentro de sus
`DATOS`); si el más viejo sin acuse no se confirma en 200 ms se reenvían
todos los que no tienen acuse, con la espera duplicándose hasta 2 s; tras 20
vueltas sin avance la sesión se da por perdida. El tipo `Extremo` no sabe de
sockets ni de relojes: lo usan igual este programa y la herramienta.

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
- `protocolo.rs`: ver la zona protegida. Si cambia, sube `VERSION` y se
  recompila la herramienta.

## Dónde tener más cuidado
- **El latido es la vida del transporte.** Un cambio que deje al bucle
  bloqueado más de 3 s (una espera larga del servicio `red`, por ejemplo)
  hace que toda parada parcial vuelva al serie.
- **Un solo gdb a la vez**: el último `HOLA` gana; un segundo puente le
  quita la sesión al primero.
- **No hay autenticación.** Cualquiera que llegue al puerto UDP 20054 puede
  abrir una sesión y leer o escribir la memoria del núcleo. Hoy solo corre
  cuando `inicio` lo lanza.
- **No se probó todavía en la máquina real**: la máquina de César no tiene
  cable en la Ethernet y el manejador RNDIS del teléfono se escribe aparte.

## Pruebas
Sección «depuración por red» de `inicio` (declaración [inicio](inicio.md)):
el protocolo en el mismo proceso con pérdidas, repeticiones y desorden
simulados y sus rechazos de formato; y el lanzamiento: aviso de listo por
`estado`, el transporte suyo (`YaExiste` para otro) y el puerto UDP suyo
(`PuertoOcupado`), y el proceso vivo. La prueba con gdb de verdad la describe
la declaración [depurador](depurador.md).

Fecha de esta declaración: 2026-12-20.
