---
id: fallos
tipo: declaracion
capa: base
codigo: nucleo/src/fallos/
depende_de: [comun, sinc, cpu, memoria, reloj, consola, registro, opciones, tareas, avisos, errores, medicion, depurador, seguridad, volcado, pila-sombra]
decisiones: [D-029, D-035, D-045]
errores: [E-022, E-453]
zonas_protegidas:
  - ruta: nucleo/src/fallos/mod.rs#reentrada
    huella: ""
    motivo: "Los tres niveles del fallo dentro del fallo y la elección de la CPU dueña: un cambio puede dejar la máquina sin pantalla de fallo, repetir el fallo para siempre o dejar que dos CPU escriban a la vez."
  - ruta: nucleo/src/fallos/region.rs#leer_nucleo
    huella: ""
    motivo: "Única forma de leer memoria dudosa dentro de un fallo: traduce cada página con las tablas antes de tocarla. Leer directo puede producir otro fallo dentro del fallo."
  - ruta: nucleo/src/fallos/pila.rs#recorrer
    huella: ""
    motivo: "Validaciones de cada marco de la cadena de llamadas (pila conocida, alineación, orden, lectura segura). Quitar una deja que un rbp dañado lea memoria sin mapear."
  - ruta: nucleo/src/fallos/machine_check.rs#machine_check
    huella: ""
    motivo: "Decide qué machine check es fatal y limpia los bancos de los recuperables; corre en su pila IST sin candados ni memoria dinámica."
---

# fallos

Lo que hace el núcleo cuando algo sale mal ([D-035](../decisiones/D-035.md)):
cuando falla, lo muestra completo, tan lejos como se pueda, para no arreglar a
ciegas. Investigación base: [I-014](../investigacion/externa/I-014.md).

## Qué hace y qué promete

- **Fallo del núcleo** (pánico, excepción en modo núcleo, candado agotado, CPU
  trabada, machine check fatal): una sola CPU, la dueña, detiene a las demás,
  toma la consola y el registro, limpia la pantalla y muestra la pantalla de
  fallo. Todo sale también por el puerto serie. Después se queda detenida
  mostrándola: no reinicia.
- **Fallo de un programa** (`fallo_de_programa`): lo muestra completo en la
  consola con nombre del proceso e hilo, excepción con su nombre y explicación,
  código de error decodificado, dirección y región, registros, bytes en `rip`,
  pila y cadena de llamadas con símbolos del ELF del programa si lo registró
  (`Proceso::simbolos()`). El sistema sigue.
- La pantalla tiene 25 bloques en orden de utilidad: parar las demás CPU, tomar
  consola y registro, registrar la causa, limpiar, título, qué pasó, código de
  error, dirección (CR2) y su región, dónde (símbolo), quién (CPU, hilo,
  proceso), cadena de llamadas, registros, bytes en `rip`, pila, candados, otras
  CPU, memoria, tiempo, lo que pasó antes (contaminación), depurador (si había
  un transporte del depurador en modo usuario: que quedó caído y que el
  depurador vuelve al serie; `depurador::escribir_caida`), trazas, últimas
  líneas del registro y el volcado ([volcado](volcado.md)), antes del pie. Al
  terminar los bloques (con el volcado ya guardado) llama una vez a
  `depurador::tras_caida` (sesión por el serie sobre el marco del fallo si el
  depurador estaba activo). Lo que no cabe en la pantalla (dejando dos filas de
  reserva para el pie) va solo al serie, nunca se pierde.
- **Fallo dentro del fallo**: nivel 1, la pantalla completa; nivel 2, un bloque
  que falla se omite con un aviso en pantalla y una línea mínima por el serie y
  se sigue con el siguiente (hasta 8 veces); nivel 3, bytes crudos por el
  puerto 0x3F8 y detención. Otra CPU que falla a la vez guarda su estado y se
  detiene.
- Nada del camino de fallos usa memoria dinámica ni toma un candado que otra
  CPU pudiera tener. La memoria dudosa (pilas, `rip`, `rbp`) se lee solo con
  `region::leer_nucleo`, que traduce la página antes de tocarla.
- **Cadena de llamadas** (`pila::recorrer`): sigue los punteros de marco (el
  núcleo se construye con `-C force-frame-pointers=yes`), valida cada marco
  (alineado, dentro de una pila conocida —del hilo, IST o de arranque—, más
  arriba que el anterior, retorno dentro del texto), máximo 64 marcos, y cruza
  las interrupciones: si el retorno cae en la entrada común y justo encima hay
  un `MarcoInterrupcion` coherente, muestra dónde se interrumpió y sigue por la
  pila de origen.
- **Símbolos** (`simbolos`): tabla ordenada de las funciones y objetos con
  tamaño de la `.symtab` del ELF del núcleo (`InfoArranque.nucleo_elf_*`);
  buscar no usa memoria dinámica. Resta `InfoArranque.nucleo_virtual` a las
  direcciones en ejecución.
- **Vigilante** (`vigilante`): cada CPU sube un latido en cada cambio de hilo y
  en un temporizador propio de un segundo; el mismo temporizador revisa a las
  demás. Una CPU que no avanza en 10 s recibe una NMI y muestra su propia
  pantalla de fallo con el estado en que está atascada; si ni la NMI responde
  en un segundo, la CPU que lo detectó muestra el fallo con lo que sabe.
- **Hilos**: el bloque «hilos» deja en el registro, por cada uno, sus llamadas en el núcleo (`N`) y en su programa (`P`, desde su base)
  (2026-12-30, sin probar en la máquina real).
- **Machine check**: en AMD con SMCA lee los bancos (`MCA_STATUS`, `ADDR`,
  `MISC0`, `IPID`, `SYND`), decodifica el bloque del procesador por `IPID` y el
  tipo de error por el código de `STATUS`. Es fatal si algún banco tiene `UC` con
  `EN`, o `PCC`, o `MCG_STATUS.RIPV` es 0; si no, limpia los bancos, lo cuenta
  y lo informa por el registro desde el temporizador del vigilante.
  En los AMD sin SMCA lee los bancos heredados con la misma regla. En Intel
  ([I-061](../investigacion/externa/I-061.md)) el #MC llega a todas las CPU: la que no
  tiene error propio vuelve. Con recuperación (SER), un dato dañado que nadie usó
  solo aparta su página; el que leyó un programa le llega como excepción 18
  (`memoria_danada`, por `VECTOR_REVISAR`), y el que leyó el núcleo es fatal.
  Lo de Intel y lo de AMD sin SMCA: 2026-12-25, está escrito, sin probar en la máquina real.
- **NMI**: una parada pedida por otra CPU guarda su instantánea y detiene la CPU;
  una pedida por el vigilante muestra el fallo; las demás se cuentan e informan
  después. Reconoce los errores de paridad o de canal del puerto 0x61.

- **#CP (vector 21):** anota el evento `PILA_SOMBRA` en el registro de
  seguridad; de usuario va al programa como cualquier excepción, del núcleo
  es un fallo del núcleo. La pantalla y el informe de un programa decodifican
  su código (NEAR-RET, FAR-RET/IRET, ENDBRANCH, RSTORSSP, SETSSBSY, ENCL) y
  muestran SSP; en un programa, también la región de su pila sombra.
- **Protección** (`Tipo::Proteccion`, `proteccion(mensaje)`): un canario
  roto detiene el núcleo con el contexto de quien lo detectó.
- **Volcado:** el bloque «volcado» guarda el fallo en la región persistente
  y el arranque siguiente lo entrega a `inicio`
  (declaración [volcado](volcado.md)).
- Un programa terminado por un fallo anota el evento `FALLO_PROGRAMA`.

### Interfaz (`crate::fallos`)

| Elemento | Qué hace |
|---|---|
| `iniciar(&InfoArranque) -> Result<usize, Error>` | Fija la pila de arranque e indexa los símbolos del ELF del núcleo; devuelve cuántos. Sin él todo funciona, sin nombres |
| `excepcion(&mut MarcoInterrupcion)` | Excepción que no es fallo de página: si es el #GP de un MSR pedido por un programa, sigue en su reparo (`cpu::msr`, [nucleo-ancla](nucleo-ancla.md)); si no, primero se la da a `depurador::excepcion` (si la atiende, el núcleo sigue; E-022); si no, de usuario va a `avisos::excepcion_de_usuario` y del núcleo es fallo del núcleo |
| `nmi(&mut MarcoInterrupcion)` | Manejador de NMI (pila IST 2: usa menos de 8 KiB hasta decidir). Después de la parada por pánico y antes del vigilante, una NMI de pausa (`ipi::tomar_pausa_pedida`) va a `depurador::en_pausa` |
| `escribir_cadena(w, rip, rsp, rbp, cpu)`, `leer_memoria_nucleo`, `describir_region`, `es_texto_nucleo`, `escribir_rflags` | Para el depurador del núcleo: lo mismo que usa la pantalla de fallo, sin memoria dinámica ni candados |
| `vigilante::tras_parada()` | Tras una parada del depurador, da a todas las CPU por vistas; el vigilante no revisa mientras `depurador::en_parada()` |
| `simbolos::direccion_de(nombre)` | Dirección del símbolo con ese nombre legible o crudo (recorre la tabla; sin memoria dinámica) |
| `machine_check(&mut MarcoInterrupcion)` | Manejador del vector 18; no vuelve si es fatal. CR4.MCE lo pone `errores` en cada CPU al iniciar (antes nadie lo ponía) |
| `nombre_bloque(ipid)`, `escribir_codigo_error(w, código)` (`pub(crate)`) | Nombre del bloque SMCA de un banco y texto del código de error de MCA; los usa también `errores` para registrar los corregidos y diferidos |
| `bloqueo_candado(direccion: usize, duena: u32) -> !` | Lo llama `sinc::Candado` tras 5 s o al tomarse dos veces en la misma CPU |
| `fallo_nucleo(&MarcoInterrupcion, &str) -> !` | Fallo del núcleo con el marco del procesador |
| `fallo_de_programa(&Arc<Hilo>, &MarcoInterrupcion, &Excepcion)` | Muestra el fallo de un programa |
| `registrar_parada(&MarcoInterrupcion)` | La CPU que recibe la IPI de parada guarda su estado antes de `ipi::detener_esta_cpu()` |
| `en_curso() -> bool` | Alguna CPU ya tomó un fallo (la barra y quien dibuje deben callar) |
| `contaminar(bandera)`, `contaminacion::*` | Anota cosas ya ocurridas que pueden explicar un fallo posterior |
| `vigilante::latido()`, `vigilante::iniciar_cpu()` | Latido de esta CPU; arma su temporizador de vigilancia |
| `simbolos::{nombre_de, escribir_simbolo, escribir_nombre, disponible}` | Símbolos del núcleo para quien los necesite |
| `#[panic_handler]` | Pantalla de fallo con mensaje, archivo y línea |

### Reglas
- `bloqueo_candado`, el pánico y los fallos sin marco capturan su contexto
  con ensamblador (`rsp`, `rbp`, `rip`, `cs`, `ss`, `rflags`): la cadena
  empieza ahí y salta los marcos propios del camino de fallos. Solo ese
  contexto es fiable: los demás registros de un pánico no se guardan.
- No se registra con `error!` desde un manejador de NMI ni de machine check (el
  candado del registro podría estar tomado): se cuenta y el vigilante lo informa.
- Orden de candados: registro antes que consola. La pantalla de fallo toma
  ambos con `modo_panico` solo después de detener las demás CPU.
- Los mensajes de la pantalla son para leer en una pantalla de 80 columnas o
  más; el texto usa `µ`, `·`, `—`, `→` pero ni bloques ni líneas de caja (la
  fuente no los tiene).
- El tipo de las fallas anidadas se anota en `Datos::anidado`; un fallo del
  núcleo en la CPU dueña después del nivel 3 solo puede ver el serie.
- La pila IST de NMI deja 8 KiB al manejador; la pantalla de fallo empieza en
  `nmi` solo cuando ya no hay vuelta atrás y consume menos de eso (los búferes
  grandes son estáticos).

## Se toca libremente
Textos de los bloques, el orden de los bloques que no sean los cuatro de
preparación, los topes de líneas por bloque, los nombres de bloques de
`IPID`, las explicaciones de excepciones, mientras se cumplan las promesas de
arriba.

## No tocar sin revisar
- `fallos/mod.rs` (`reentrada`, `fallo`, `nivel_3`): ver el motivo arriba.
- `fallos/region.rs` (`leer_nucleo`): ver el motivo arriba.
- `fallos/pila.rs` (`recorrer`): ver el motivo arriba.
- `fallos/machine_check.rs` (`machine_check`): ver el motivo arriba.

## Dónde tener más cuidado
- La suposición de `recorrer` sobre la entrada de interrupciones (`rbp` no
  cambia antes de `call despachar` y el marco queda en `rbp + 16`) depende de
  `cpu/entradas.rs`; si cambia ese ensamblador, la cadena deja de cruzar
  interrupciones (no hay daño: se corta con un motivo).
- `registrar_parada` tiene que llamarse desde el despacho de `VECTOR_PARADA`
  antes de `detener_esta_cpu`; si no, esas CPU salen como «sin instantánea».
- La decodificación de machine check sigue el manual de AMD64 y las tablas de
  `IPID` que usa el resto de la industria; los valores crudos se imprimen
  siempre al lado para poder comprobarlos contra la máquina real.
- `fallo_de_programa` carga el ELF del programa en un `Vec` de hasta 32 MiB para
  simbolizar; sin memoria deja el informe con solo direcciones.
- El vigilante usa el TSC con la frecuencia calibrada de `reloj`: antes de la
  calibración no vigila.

- El bloque «volcado» corre con las demás CPU detenidas y sin memoria
  dinámica; si falla, la regla del nivel 2 lo salta como a cualquier bloque.

## Lo que falta
- La excepción 18 no lleva la dirección virtual del dato dañado, solo el `rip`.
- En AMD un dato dañado leído por un programa sigue siendo fatal.

## Pruebas
Prueba real en la máquina de César (arranque desde USB), con el programa
`inicio` provocando cada caso: un `panic!`, una división por cero en el núcleo,
un acceso a puntero nulo y a la página de guarda de una pila, un candado tomado
dos veces, una CPU con interrupciones apagadas en un bucle (el vigilante a los
10 s), un programa que falla en modo usuario con y sin ELF registrado. Se
comprueba que cada pantalla muestra los bloques esperados, que el serie recibe
todo, y que un fallo forzado dentro de un bloque deja el aviso y sigue.
La sección «seguridad» de `inicio` comprueba el #CP de un hijo, el volcado de
prueba y el del arranque anterior; con `probar_fallo=canario` o
`probar_fallo=pila_sombra` el núcleo cae a propósito a la pantalla de
fallos al final de las pruebas.
