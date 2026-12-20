---
id: puente-depuracion
tipo: declaracion
capa: pieza
codigo: herramientas/puente-depuracion
depende_de: [depuracion-red]
decisiones: [D-011, D-029, D-035]
errores: []
zonas_protegidas: []
---

# puente-depuracion

Herramienta **del lado de Arch** (`herramientas/puente-depuracion`, crate
`puente-depuracion`), en Rust con `std` y sin dependencias. **No entra a la
imagen de Nuvarok**: corre en la computadora con Arch desde la que se
depura. Hace de puente entre gdb, que habla TCP local (`target remote`), y el
programa [depuracion-red](depuracion-red.md) de Nuvarok, que habla UDP con
el protocolo de paquetes numerados con acuse y reenvío. Investigación:
[I-030](../investigacion/externa/I-030.md).

## Qué hace y qué promete
- **Uso**: `puente-depuracion <dirección-de-nuvarok>[:puerto] [--escuchar
  <dir:puerto>]`. El puerto de Nuvarok por omisión es 20054 y gdb se conecta
  por omisión a `127.0.0.1:1234`: en gdb, `target remote 127.0.0.1:1234`
  (con el ELF del núcleo cargado; `qOffsets` reubica los símbolos). Sin
  argumentos o con uno de más, dice el uso y sale con código 2.
- **Protocolo**: incluye tal cual `usuario/depuracion-red/src/protocolo.rs`
  (`#[path]`): un solo lugar para el protocolo, compartido con el programa.
- **Una sesión por gdb**: al aceptar a gdb abre un socket UDP propio, manda
  `HOLA` con un número de sesión nuevo cada 500 ms hasta recibir `HOLA_OK`
  (hasta 10 s; si no llega, dice las causas posibles y cierra a gdb). Después
  pasa los bytes en los dos sentidos sin mirarlos: lo que escribe gdb va al
  flujo hacia Nuvarok, lo que llega en orden va a gdb. Al irse gdb, o si
  Nuvarok deja de contestar (`MAX_REENVIOS` vueltas sin avance), manda
  `ADIOS` tres veces, escribe las cuentas (bytes y paquetes enviados,
  reenviados, recibidos y descartados) y espera al siguiente gdb.
- Atiende un gdb a la vez.
- Escribe todo lo que pasa en la salida de errores, en español: dónde
  escucha, la sesión, los datagramas que no entiende y por qué termina cada
  sesión.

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
- La línea `#[path]` que incluye el protocolo: si se copia el archivo en vez
  de incluirlo, los dos lados pueden quedar con protocolos distintos.

## Dónde tener más cuidado
- El bucle es de sondeo (lee TCP sin bloquear y UDP con 5 ms de espera):
  simple, con algo de uso del procesador mientras hay una sesión.
- Sin autenticación (igual que el programa): el puerto UDP de Nuvarok lo
  alcanza cualquiera de la red.

## Pruebas
No tiene pruebas propias en Nuvarok. El protocolo que usa lo prueba `inicio`
(sección «depuración por red») en el mismo proceso, con pérdidas simuladas.
La prueba real es una sesión de gdb contra la máquina de César (declaración
[depurador](depurador.md), «Pruebas»).

Fecha de esta declaración: 2026-12-20.
