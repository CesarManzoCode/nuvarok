---
id: registro
tipo: declaracion
capa: base
codigo: nucleo/src/registro.rs
depende_de: [comun, sinc, cpu, reloj, memoria, consola, volcado]
decisiones: [D-011, D-029, D-035, D-038, D-056, D-059]
errores: [E-273]
zonas_protegidas:
  - ruta: nucleo/src/registro.rs#formato-de-entrada
    huella: ""
    motivo: "El formato de la cabecera y de las entradas lo leen los programas y el arranque siguiente: cambiarlo rompe la lectura del registro previo y de `leer_desde`."
---

# registro

Registro del núcleo en memoria, con las opciones de arranque (`nucleo/src/opciones.rs`,
que forma parte de esta pieza). Investigación base:
[I-006](../investigacion/externa/I-006.md) (partes 1, 9 y 16) e
[I-007](../investigacion/externa/I-007.md).

## Qué hace y qué promete

- Anillo de mensajes de 1 MiB en la región física de registro persistente que
  deja el cargador (`InfoArranque.registro_previo`); usa solo el primer MiB
  de la región: el resto es del volcado de fallos ([volcado](volcado.md)). Si no hay, un anillo
  estático de 256 KiB (sin supervivencia a reinicios).
- Sobrevive a un reinicio en caliente: dos cabeceras alternadas con firma,
  versión, secuencia, posición y suma de verificación; la de mayor generación
  válida manda, y cada escritura se manda a la RAM con `clflush` + `mfence`.
- Al iniciar: si la cabecera es válida, copia lo anterior a un búfer estático
  de 1 MiB (`registro_previo()`) y empieza un anillo nuevo.
- Cada mensaje queda en el anillo y, salvo `depurar!`, en la consola (error en
  rojo, aviso en amarillo) con prefijo `[segundos.micros cpuN]`. `depurar!` solo
  va a la consola si la opción `depurar` está activa. Terminado el arranque
  (`arranque_terminado`), `info!` deja de salir a la consola y queda solo en el
  registro, salvo con `pruebas` o `depurar` ([E-273](../errores/E-273.md)).
- Seguro desde interrupciones y desde varias CPU: el `Candado` apaga
  interrupciones. Sin memoria dinámica: el mensaje se formatea en un búfer fijo
  de 512 bytes y, si no cabe, se recorta con «…».
- Antes de `cpu_lista()` el índice de CPU que se anota es 0 (la parte por CPU
  aún no existe); `reloj::monotonico()` puede dar 0 antes de calibrar.

### Interfaz (`crate::registro`)

| Elemento | Qué hace |
|---|---|
| `iniciar(&InfoArranque)` | Toma la región, rescata el registro previo, empieza de nuevo |
| `registrar(Nivel, fmt::Arguments)` | Lo que llaman las macros |
| `info!`, `aviso!`, `error!`, `depurar!` | Macros en la raíz del crate (`crate::info!`) |
| `registro_previo() -> Option<&'static [u8]>` | Entradas del arranque anterior |
| `leer_desde(secuencia, &mut [u8]) -> (bytes, siguiente)` | Entradas completas desde la secuencia dada |
| `ultimas_lineas(n, &mut dyn fmt::Write) -> fmt::Result` | Últimas `n` líneas en texto |
| `arranque_terminado()` | Desde ahí lo informativo no sale a la consola |
| `cpu_lista()` / `cpu_actual() -> usize` | Activa el índice real de CPU |
| `modo_panico()` | Toma el registro aunque otra CPU detenida lo tuviera |
| `Nivel`, `CABECERA_ENTRADA`, `LARGO_MAXIMO_TEXTO`, `TAMANO_MAXIMO_ENTRADA` | Formato |

### Formato de entrada
(Lo leen los programas y el arranque siguiente; todo little endian; una entrada
va pegada a la siguiente.)

| Desplazamiento | Tipo | Campo |
|---|---|---|
| 0 | u64 | secuencia, consecutiva, empieza en 0 en cada arranque |
| 8 | i64 | instante monotónico en nanosegundos |
| 16 | u16 | índice de CPU |
| 18 | u8 | nivel: 0 error, 1 aviso, 2 info, 3 depurar |
| 19 | u8 | reservado, 0 |
| 20 | u32 | largo del texto, 0 a 512 |
| 24 | — | texto UTF-8 sin terminador |

`leer_desde` copia solo entradas enteras. Con un destino de al menos 536 bytes
(`TAMANO_MAXIMO_ENTRADA`) siempre avanza. Si la secuencia pedida ya se perdió,
empieza por la más vieja que queda. La cabecera de la región (dos copias de 64
bytes seguidas del anillo) está descrita en el comentario del módulo.

## Opciones del núcleo

La línea (`InfoArranque.opciones`) se separa por espacios: banderas (`depurar`)
o pares `clave=valor`. Si una clave se repite, gana la última. API:
`opciones::opcion(nombre) -> Option<&'static str>`, `opciones::bandera(nombre) -> bool`
(sola o con `=si`, `=1`, `=true`; `=no`, `=0` la apagan),
`opciones::opcion_numero(nombre) -> Option<u64>`.

| Opción | Efecto | Quién la lee |
|---|---|---|
| `pruebas` | `inicio` corre todas sus pruebas y guarda el informe antes de entrar a Nuvarok; el cargador trae además `\NUVAROK\PRUEBAS`. Apagada de fábrica (D-038, D-056) | `arranque`, `programas`, `registro` |
| `medir` | Graba en la USB de arranque cómo rinde todo mientras se usa ([medicion](medicion.md), [inicio](inicio.md)). Se puede poner junto con `pruebas`. Apagada de fábrica (D-059) | `medicion`, `programas` |
| `depurar` | Los mensajes `depurar!` también salen a la consola | `registro` |
| `serie=no` | No se toca el puerto serie COM1 | `consola` |
| `cpus=N` | Cantidad máxima de CPU que se arrancan | `cpu` |
| `sin_iommu` | No se activa el IOMMU | `iommu` |
| `escala=2` | Texto de la consola al doble de tamaño | `consola` |
| `depurador`, `depurador=monitor` | Depurador del núcleo con monitor mínimo por el serie y la pantalla | `depurador` |
| `depurador=gdb` | Depurador del núcleo con el protocolo remoto de gdb por el serie (la consola deja el serie) | `depurador` |
| `depurador_parar` | Con el depurador activo, detenerse al arrancar | `depurador` |
| `depurador_espera=N` | Segundos que una parada espera a que alguien la atienda antes de seguir sola (0 = sin límite con serie; por omisión 30) | `depurador` |
| `depuracion_red=<clave>` | Enciende la depuración del núcleo por la red: solo con ella el núcleo acepta un transporte del depurador con `modo_depurador::RED` y le entrega la clave (16 a 64 bytes, sin espacios) con que `depuracion-red` y `puente-depuracion` autentican cada datagrama. Sin ella el depurador no se expone por la red. La clave no se muestra nunca | `depurador` |

### Contadores
Atómicos que se actualizan al agregar, reiniciar y tomar la región:
entradas escritas, entradas perdidas (las que el anillo descarta al hacer
sitio), bytes usados, capacidad del anillo y si es persistente.
`registro::estadisticas()` los entrega sin tomar el candado del anillo.
Los usa [estadisticas](estadisticas.md).

## Se toca libremente
Los cuerpos de las funciones y la forma en que se muestra cada línea, mientras
no cambie el formato de entrada ni las promesas de arriba.

## No tocar sin revisar
- `nucleo/src/registro.rs#formato-de-entrada`: cabeceras y entradas. Un cambio
  exige subir la versión de la cabecera y revisar lo que lee el registro previo
  y los programas que usan `leer_desde`.

## Dónde tener más cuidado
- Orden de candados: registro antes que consola. `registrar` suelta el del
  registro antes de tocar la consola; `ultimas_lineas` los anida (la consola
  como salida).
- No registrar mensajes desde dentro de `ultimas_lineas` ni desde un `Display`
  que se esté imprimiendo con la consola.
- La supervivencia depende de que la memoria de la región no la borre el
  firmware ni la máquina al reiniciar; hay que confirmarlo en la máquina real.

- Las últimas líneas del registro entran también en el volcado de un fallo
  del núcleo (sección `REGISTRO`).

## Pruebas
Prueba real: reiniciar en caliente tras un pánico y comprobar que
`registro_previo()` trae las últimas líneas del arranque anterior; llenar el
anillo y comprobar que `leer_desde` y `ultimas_lineas` siguen coherentes tras
dar la vuelta.
