---
id: puente-depuracion
tipo: declaracion
capa: pieza
codigo: herramientas/puente-depuracion
depende_de: [depuracion-red]
decisiones: [D-011, D-029, D-035]
errores: [E-044]
zonas_protegidas: []
---

# puente-depuracion

Herramienta **del lado de Arch** (`herramientas/puente-depuracion`, crate
`puente-depuracion`), en Rust con `std` y sin dependencias. **No entra a la
imagen de Nuvarok**: corre en la computadora con Arch desde la que se
depura. Hace de puente entre gdb, que habla TCP local (`target remote`), y el
programa [depuracion-red](depuracion-red.md) de Nuvarok, que habla UDP con
el protocolo de paquetes numerados con acuse y reenvío, cada datagrama
autenticado con HMAC-SHA-256 y la clave que el usuario puso en la opción de
arranque del núcleo `depuracion_red=<clave>`. Investigación:
[I-030](../investigacion/externa/I-030.md).

## Qué hace y qué promete
- **Uso**: `puente-depuracion <dirección-de-nuvarok>[:puerto] --clave
  <clave> [--escuchar <dir:puerto>]`, o con `--clave-archivo <archivo>` en
  vez de `--clave` (toma la primera línea del archivo, sin espacios al
  borde: así la clave no queda en la lista de procesos ni en el historial
  del intérprete). La clave es la misma de la opción de arranque
  `depuracion_red=<clave>` del núcleo, de 16 a 64 bytes; sin clave, o con
  una de otro largo, dice el uso y sale con código 2. El puerto de Nuvarok
  por omisión es 20054 y gdb se conecta por omisión a `127.0.0.1:1234`: en
  gdb, `target remote 127.0.0.1:1234` (con el ELF del núcleo cargado;
  `qOffsets` reubica los símbolos). Sin argumentos o con uno de más, dice el
  uso y sale con código 2. **La clave no la escribe nunca.**
- **Protocolo**: incluye tal cual `usuario/depuracion-red/src/protocolo.rs`
  y `usuario/depuracion-red/src/autenticacion.rs` (`#[path]`): un solo
  lugar para el protocolo, SHA-256 y HMAC-SHA-256, compartido con el
  programa.
- **Una sesión por gdb**: al aceptar a gdb abre un socket UDP propio, toma
  16 bytes al azar de `/dev/urandom` (Nc) y un número de sesión al azar, y
  manda `HOLA` (con Nc, autenticado con la clave) cada 500 ms hasta recibir
  un `HOLA_OK` que verifique con la clave y traiga su Nc (hasta 10 s; si no
  llega, dice las causas posibles, entre ellas que Nuvarok no arrancó con la
  opción o que la clave no es la misma, y cierra a gdb). Deriva las claves
  de la sesión y manda enseguida un `ACUSE`, que le confirma la sesión a
  Nuvarok. Después pasa los bytes en los dos sentidos sin mirarlos: lo que
  escribe gdb va al flujo hacia Nuvarok, lo que llega en orden y verificado
  va a gdb. Al irse gdb, o si Nuvarok deja de contestar (`MAX_REENVIOS`
  vueltas sin avance) o manda `ADIOS`, manda `ADIOS` tres veces (cada uno
  con su contador), escribe las cuentas (bytes y paquetes enviados,
  reenviados, recibidos y descartados, y los datagramas rechazados por la
  etiqueta o por repetidos) y espera al siguiente gdb.
- Atiende un gdb a la vez.
- Escribe todo lo que pasa en la salida de errores, en español: dónde
  escucha, la sesión, los datagramas rechazados (el primero y uno de cada
  cien, con el motivo) y por qué termina cada sesión.

### Cómo se compila
`./construir.sh` la compila al final, para el anfitrión, con su propio
directorio de salida:
`cargo build --release --manifest-path herramientas/puente-depuracion/Cargo.toml --target-dir target/herramientas`.
El ejecutable queda en `target/herramientas/release/puente-depuracion`. Su
`Cargo.toml` tiene su propio `[workspace]`: no es miembro del espacio de
trabajo de Nuvarok (que se compila para `x86_64-unknown-none`).

### Por USB
Igual que por red: se le da la dirección que el teléfono le dio a Nuvarok
por RNDIS, si la computadora con Arch llega a ella (declaración
[red](red.md), [I-030](../investigacion/externa/I-030.md) §5).

## Se toca libremente
Los textos, los plazos del saludo y la vuelta del bucle (5 ms).

## No tocar sin revisar
- Las líneas `#[path]` que incluyen el protocolo y la autenticación: si se
  copian los archivos en vez de incluirlos, los dos lados pueden quedar con
  protocolos distintos.
- `MIN_CLAVE` y `MAX_CLAVE` repiten `MIN_CLAVE_DEPURACION_RED` y
  `MAX_CLAVE_DEPURACION_RED` de `comun::llamadas` (la herramienta no depende
  de `comun`): si cambian allá, cambian aquí.

## Dónde tener más cuidado
- El bucle es de sondeo (lee TCP sin bloquear y UDP con 5 ms de espera):
  simple, con algo de uso del procesador mientras hay una sesión.
- La clave da acceso a la memoria del núcleo (E-044): `--clave` la deja en
  la lista de procesos de Arch mientras corre; `--clave-archivo` no.
- Autenticado, no cifrado: quien vea la red ve lo que gdb lee y escribe.

## Pruebas
No tiene pruebas propias en Nuvarok. El protocolo y la autenticación que usa
los prueba `inicio` (sección «depuración por red») en el mismo proceso, con
pérdidas simuladas, vectores de FIPS 180-2 y RFC 4231 y los rechazos.
La prueba real es una sesión de gdb contra la máquina de César (declaración
[depurador](depurador.md), «Pruebas»).

Fecha de esta declaración: 2026-12-20.
