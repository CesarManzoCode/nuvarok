---
id: politica-energia
tipo: declaracion
capa: pieza
codigo: usuario/politica-energia
depende_de: [comun, biblioteca, nucleo, energia, aspm, hibernar, programas]
decisiones: [D-009, D-011, D-021, D-029, D-030, D-031, D-035, D-045]
errores: [E-288]
zonas_protegidas:
  - ruta: usuario/politica-energia/src/protocolo.rs#forma
    huella: ""
    motivo: "La forma en bytes de peticiones, respuestas, avisos, `Config` y `Vivo` (campos en orden, 8 bytes cada uno) la comparten el servicio y cada cliente que use otra copia de la biblioteca; cambiar el orden o el tamaño sin cambiar los dos lados hace que lean valores corridos sin ningún error."
  - ruta: usuario/politica-energia/src/main.rs#ejecutar
    huella: ""
    motivo: "Es lo único del servicio que apaga, reinicia, suspende o hiberna la máquina. Las inhibiciones se miran antes de llamar al núcleo; una acción que se cuele sin mirarlas, o una acción por inactividad que no quede marcada como hecha, puede dormir o apagar la máquina sin que el usuario lo quiera."
---

# politica-energia

La política de energía de Nuvarok, en modo usuario: el servicio
`politica-energia` (`usuario/politica-energia`, ejecutable del mismo nombre) y
la biblioteca de su protocolo y su cliente (crate `politica_energia`). En los
kernels monolíticos esto vive dentro del kernel; en Nuvarok es una pieza de
modo usuario ([I-006](../investigacion/externa/I-006.md), tabla «Lo que en
Nuvarok va en modo usuario»; [D-021](../decisiones/D-021.md),
[D-029](../decisiones/D-029.md), [D-030](../decisiones/D-030.md)). El núcleo
solo ofrece los mecanismos ([energia](energia.md)): este servicio decide qué
perfil de frecuencia usar y cuándo dormir, apagar o reiniciar. Todo lo que
decide lo elige el usuario; lo que no eligió es lo de una máquina Linux normal
([D-009](../decisiones/D-009.md)), sin nada de la interfaz de Linux
([D-031](../decisiones/D-031.md)). De dónde sale cada valor por omisión:
[I-018](../investigacion/externa/I-018.md). Escrita en Rust sin dependencias
y sin código ajeno ([D-011](../decisiones/D-011.md),
[D-045](../decisiones/D-045.md)). Fecha: 2026-12-19.

## Qué hace y qué promete

### Arranque
- Va en el paquete de arranque como `\NUVAROK\PROGRAMAS\POLITICA-ENERGIA.ELF`
  (`construir.sh`); el cargador lo entrega a `inicio` como
  `politica-energia.elf`. `inicio` lo arranca con `biblioteca::lanzar` (el
  mecanismo único de carga; [biblioteca](biblioteca.md),
  [programas](programas.md)) y le entrega en su mensaje inicial
  (`protocolo::entrega`): el canal de control, su primer cliente
  (`papel::CANAL`, nombre `control`); un recurso con la parte `Energia`
  (`papel::RECURSO`, nombre `energia`); y, opcional, un recurso con la parte
  `Acpi` (`papel::RECURSO`, nombre `acpi`), solo para leer la tapa. Las toma
  con `Inicio::tomar_papel`.
- Sin el canal o sin el recurso de energía escribe en la consola qué falta y
  termina con `-NoEncontrado`.
- Al arrancar: se suscribe a los eventos de energía (`EnergiaEventosObtener`)
  y pide al núcleo la política de `Config::POR_OMISION`. Si el núcleo no
  tiene control de frecuencia (`NoSoportado`) sigue sin decir nada; cualquier
  otro rechazo lo escribe en la consola y sigue. Ninguno lo detiene.

### Configuración (`protocolo::Config`, una `clave` por campo)
| Clave | Valores | Por omisión |
|---|---|---|
| `PERFIL` | ahorro 0, equilibrado 1, rendimiento 2, fijo 3 | equilibrado |
| `PREFERENCIA` | 0..=255, o 256 = la del perfil | la del perfil |
| `FRECUENCIA_FIJA` | 0..=255 (escala CPPC o índice de estado P) | 128 |
| `ACCION_BOTON_ENCENDIDO` | ninguna 0, apagar 1, reiniciar 2, suspender 3, bloquear 4 | apagar |
| `ACCION_BOTON_REPOSO` | ídem | suspender |
| `ACCION_TAPA` | ídem | suspender |
| `ACCION_INACTIVIDAD` | ídem | ninguna |
| `PLAZO_INACTIVIDAD_MS` | ≥ 1 | 1 800 000 (30 min) |
| `ESTADO_SUSPENSION` | 0 reposo activo, 3 S3, 4 hiberna por el servicio `hibernar`, 255 automática: lo que prefiere la máquina según su FADT ([energia](energia.md)); 1 y 2 el núcleo no los hace | 255 |
| `DESPERTAR_SEGUNDOS` | 0..=u32 (0 = sin alarma) | 0 |
| `TAPA_IGNORA_INHIBICIONES` | 0 o 1 | 1 |
| `BOTONES_IGNORAN_INHIBICIONES` | 0 o 1 | 0 |
| `ASPM` (13) | firmware 0, rendimiento 1, ahorro 2, ahorro máximo 3 (`protocolo::aspm`) | firmware |

Perfil → `PoliticaFrecuencia` (modo, preferencia): ahorro (2, 255),
equilibrado (0, 128), rendimiento (1, 0), fijo (3, 128) con
`valor = FRECUENCIA_FIJA`; `PREFERENCIA` distinta de 256 reemplaza la del
perfil. Cambiar `PERFIL`, `PREFERENCIA` o `FRECUENCIA_FIJA` pide al núcleo la
política nueva solo si cambia; si el núcleo la rechaza, la configuración
vuelve a la anterior, se vuelve a pedir la anterior y la orden devuelve el
error del núcleo. `ASPM` (ahorro de energía de los enlaces PCIe,
declaración [aspm](aspm.md)) se pide al núcleo con `EnergiaAspm` al
cambiar; si el núcleo la rechaza, vuelve la anterior igual que la
frecuencia. `Hardware` (algún enlace quedó distinto; el registro del núcleo
dice cuál) cuenta como hecho. Con `firmware` (lo de una máquina Linux
normal sin elección, [D-009](../decisiones/D-009.md),
[I-024](../investigacion/externa/I-024.md)) el servicio no pide nada al
arrancar: los enlaces quedan como los dejó el firmware.
`Vivo.aspm_error` y `Vivo.aspm_enlaces` guardan el último resultado. Una
clave que no existe da `NoEncontrado`; un valor fuera de
su rango, `FueraDeRango`, y nada cambia. Nada se guarda entre arranques (no
hay disco todavía).

### Protocolo (`protocolo`, por canal con `CanalLlamar`)
Petición de 16 bytes (`orden: u32`, `a: u32`, `b: u64`, a veces una manija);
respuesta de 16 bytes (`resultado: i64` = 0 o `-(Error)`, `valor: u64`) más
los extra; aviso de 24 bytes (`tipo: u32`, `origen: u32`, `dato: u64`,
`instante: i64`). Todo en little endian. Órdenes:
- `ESTADO`: `Config` y `Vivo` (política pedida y su error, inhibiciones,
  clientes, suscritos, si escucha eventos, ms desde la última actividad,
  veces inactivo, acciones y la última con su origen y resultado, eventos
  recibidos, avisos perdidos).
- `FIJAR(clave, valor)`, `LEER(clave)`.
- `ACTIVIDAD`: el usuario hizo algo; reinicia la cuenta de inactividad. La
  mandarán los manejadores de teclado y ratón cuando existan.
- `ACCION(accion, forzar)`: ejecuta ya. Sin `forzar`, si una inhibición la
  impide devuelve `Ocupado`. `forzar` distinto de 0 y 1, o una acción que no
  existe, dan `ArgumentoInvalido`.
- `INHIBIR(que)` con el extremo de un par de eventos o de un canal: impide
  `inhibe::APAGAR` (apagar y reiniciar), `SUSPENDER`, `INACTIVIDAD` o
  `BOTONES` (el servicio no atiende botones ni tapa: los atiende otro)
  mientras quien inhibe conserve el otro extremo; devuelve su identificador.
  Otro tipo de objeto da `TipoIncorrecto`; `que` vacío o con bits de más,
  `ArgumentoInvalido`. Hasta 48.
- `SUSCRIBIR` con el extremo de un canal: avisos `PERFIL` (cambió, `dato` =
  perfil), `BLOQUEAR` (`origen` dice por qué), `ACCION` (antes de apagar,
  reiniciar o suspender, `dato` = acción) y `REANUDADO`. Hasta 32; un aviso
  que no cabe en la cola de un suscrito se cuenta como perdido; un suscrito
  que cerró se quita.
- `CONECTAR` con el extremo de un canal: un cliente más, para dárselo a otro
  programa. Hasta 15 clientes en total.
- `HIBERNADOR` (9) con el extremo de un canal conectado al servicio
  [hibernar](hibernar.md): la conexión por donde se hiberna; reemplaza a la
  anterior. Otro tipo de objeto da `TipoIncorrecto`. `inicio` se la da
  después de lanzar `hibernar`.
Una orden que necesita manija sin ella, o una que no la necesita con ella, da
`ArgumentoInvalido`; una orden desconocida, `NoSoportado`.

`cliente::Cliente` envuelve cada orden (`estado`, `fijar`, `leer`, `perfil`,
`actividad`, `accion`, `bloquear`, `inhibir` → `Inhibicion`, `suscribir` →
`Suscripcion`, `conectar` → `Cliente`, `hibernador(canal)`), con 30 s de plazo
por respuesta.

### Hibernar
La acción `suspender` con `ESTADO_SUSPENSION` = 4 y con la conexión de
`HIBERNADOR` dada no llama al núcleo: avisa `ACCION` a los suscritos y manda
`HIBERNAR` al servicio [hibernar](hibernar.md), que responde enseguida
(aceptada, o `NoEncontrado` si no hay partición de hibernación) y hiberna
después. El ciclo sigue: en su siguiente lectura de eventos da la conformidad
al aviso `SUSPENDIENDO` del núcleo (si esperara el final de la hibernación,
la preparación vencería su plazo). El resultado que se anota es el de la
respuesta (aceptada o el error); el final lo dice `hibernar`. La inhibición
`SUSPENDER` también impide hibernar. Sin la conexión, con 4 se pide al núcleo
como antes (que no suspende en S4 por `EnergiaSuspender`).

### Eventos del núcleo
El núcleo cuenta como conformidad del servicio con una suspensión que pidió
otro la lectura de `EnergiaEventos` que sigue a la que trajo `SUSPENDIENDO`.
Por eso, cuando una lectura trae `SUSPENDIENDO`, el servicio vuelve a leer
enseguida (y atiende lo que traiga esa lectura): la primera ya limpió la señal
y el ciclo no volvería a despertar para darla ([E-054](../errores/E-054.md)). Con `inhibe::BOTONES` vivo, botones y tapa no
se atienden. Si no:
- `BOTON_ENCENDIDO` → `ACCION_BOTON_ENCENDIDO`; `BOTON_REPOSO` →
  `ACCION_BOTON_REPOSO`; ambas respetan las inhibiciones salvo
  `BOTONES_IGNORAN_INHIBICIONES = 1`.
- `TAPA` → `ACCION_TAPA` solo si `_LID` dice cerrada (se busca en
  `\_SB.LID0`, `\_SB.LID`, `\_SB.LID_`, `\_SB.PCI0.LPCB.LID0`,
  `\_SB.PCI0.LPC0.LID0`, `\_SB.PCI0.SBRG.LID0`); sin recurso de ACPI o sin
  `_LID` no se actúa, porque el evento no dice si se abrió o se cerró.
  Respeta inhibiciones solo con `TAPA_IGNORA_INHIBICIONES = 0`.
- `REANUDADO` → cuenta como actividad y aviso `REANUDADO`.
- `ALARMA_RELOJ` y `SUSPENDIENDO` solo se anotan.
Si `EnergiaEventos` falla, lo escribe en la consola y deja de escuchar
(suelta el evento): el núcleo vuelve a apagar en orden con el botón de
encendido.

### Inactividad
Con `ACCION_INACTIVIDAD` distinta de ninguna y sin inhibición de
inactividad, actúa una vez cuando pasan `PLAZO_INACTIVIDAD_MS` desde la última
actividad (orden `ACTIVIDAD`, arranque del servicio o vuelta de una
suspensión); no repite hasta que haya actividad o se cambie la acción o el
plazo. Si una inhibición de inactividad se suelta con el plazo ya vencido,
actúa enseguida. La acción por inactividad respeta las inhibiciones.

### Ciclo
Un solo hilo con `ObjetoEsperarVarios` sobre el evento de energía, cada canal
de cliente (`LEGIBLE | PAR_CERRADO`) y cada inhibición (`PAR_CERRADO`), con el
plazo de inactividad como límite. Atiende hasta 16 peticiones seguidas por
cliente antes de mirar lo demás. Un error inesperado de la espera se escribe
en la consola y se reintenta a los 100 ms. Nunca termina por su cuenta.

### Consola
Solo escribe si no puede arrancar, si el núcleo rechaza el perfil inicial o
una acción que no pidió un cliente (botón, tapa, inactividad), o si falla la
espera o la lectura de eventos ([D-035](../decisiones/D-035.md)). Lo que pide
un cliente vuelve con su error en la respuesta.

Los avisos a un suscriptor lento se guardan en su buzón y salen cuando hay lugar; `avisos_perdidos` cuenta solo los que no entran en el buzón. ([E-288](../errores/E-288.md); 2026-12-23, escrito, sin probar en la máquina real).

## Se toca libremente
- Los textos de la consola y los nombres de `nombre()`.
- Los límites `MAX_CLIENTES`, `MAX_INHIBICIONES` y `MAX_SUSCRIPTORES`,
  mientras 1 + clientes + inhibiciones no pase de 64 (`ObjetoEsperarVarios`).
- `RUTAS_TAPA`, `PETICIONES_POR_VUELTA`, `PAUSA_TRAS_ERROR` y
  `ESPERA_RESPUESTA` del cliente.
- Agregar claves, órdenes o avisos al final, sin cambiar los números ni la
  forma de los que hay.

## No tocar sin revisar
- `protocolo.rs#forma`: ver el motivo arriba. Agregar campos a `Config` o a
  `Vivo` cambia `Estado::BYTES`; un cliente viejo lee de más o de menos.
- `main.rs#ejecutar`: ver el motivo arriba. Toda acción nueva que duerma,
  apague o reinicie se agrega a la tabla de lo que impide cada inhibición.
  Revisada el 2026-12-20 al agregar hibernar (rama de `suspender` con
  `ESTADO_SUSPENSION` = 4 y `HIBERNADOR`): la mira la misma inhibición
  `SUSPENDER` y anota la acción como las demás.
- `Config::POR_OMISION`: son los valores de una máquina Linux normal
  ([D-009](../decisiones/D-009.md)) según [I-018](../investigacion/externa/I-018.md);
  cambiarlos es cambiar lo que pasa cuando el usuario no eligió nada.

## Dónde tener más cuidado
- **Suspender bloquea el ciclo** hasta que la máquina vuelve: mientras
  tanto no atiende clientes. El núcleo no le pide conformidad a quien
  suspende, así que no se espera a sí mismo.
- **Apagar y reiniciar no vuelven** si salen bien; el aviso `ACCION` sale
  antes y es lo último que ven los suscritos.
- **El evento de energía es por proceso**: el núcleo entrega los botones al
  servicio mientras su manija del evento esté abierta. Si el servicio muere,
  el núcleo vuelve a apagar en orden con el botón de encendido.
- **Una suspensión que pide otro** espera la conformidad del servicio; el
  servicio la da con una segunda lectura en el mismo momento en que lee
  `SUSPENDIENDO`, salvo que esté ocupado en otra suspensión. Leer una sola vez
  no basta: la señal queda limpia y el núcleo vence su plazo de 5 s
  ([E-054](../errores/E-054.md)).
- **Hibernar no bloquea el ciclo**: `hibernar` responde al aceptar. Si
  `hibernar` está ocupado en otra hibernación, la respuesta tarda lo que
  tarde esa (hasta 60 s de plazo del cliente).
- **La acción por inactividad nunca se prueba con suspender ni apagar**:
  `inicio` solo usa `bloquear`.
- Las respuestas se escriben con `CanalEscribir`; si la cola del cliente está
  llena, la respuesta se pierde y el cliente vence su plazo.

## Pruebas
Las comprobaciones automáticas vienen apagadas
([D-038](../decisiones/D-038.md)). En la máquina de César, arrancando desde
USB, `inicio` ejercita el servicio en su sección «política de energía» (ver
[inicio](inicio.md)): carga, configuración por omisión y política del núcleo,
cada perfil leído de vuelta en `EnergiaInfo`, cada clave, inactividad con
`bloquear`, inhibiciones, avisos, acciones inválidas y un segundo cliente. No
suspende, apaga, reinicia ni hiberna. La sección de [hibernar](hibernar.md)
le da su conexión `HIBERNADOR` y comprueba que `ESTADO_SUSPENSION` sigue en la automática. Lo que queda por ver a mano: el botón de
encendido apaga en orden (con el servicio corriendo) y el de reposo y la
tapa, en una máquina que los tenga, suspenden.
