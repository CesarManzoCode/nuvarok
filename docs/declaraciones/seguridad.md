---
id: seguridad
tipo: declaracion
capa: base
codigo: nucleo/src/seguridad/ y nucleo/src/llamadas/seguridad.rs
depende_de: [comun, nucleo, cpu, sinc, memoria, tareas, objetos, fallos, reloj, registro, opciones, llamadas, pila-sombra, volcado]
decisiones: [D-011, D-021, D-029, D-031, D-035]
errores: []
zonas_protegidas:
  - ruta: nucleo/src/seguridad/canario.rs#__stack_chk_guard
    huella: ""
    motivo: "Símbolo que el compilador lee por la GOT en cada función protegida: nombre, tipo y mutabilidad fijos."
  - ruta: nucleo/src/seguridad/canario.rs#__stack_chk_fail
    huella: ""
    motivo: "Corre con la pila pisada: no puede volver, ni tomar candados ni pedir memoria antes de caer a la pantalla de fallos."
  - ruta: nucleo/src/seguridad/mod.rs#anotar
    huella: ""
    motivo: "Anillo sin candados que se usa desde excepciones, fallos de página y la pantalla de fallos: un candado o una espera aquí congela la máquina."
---

# seguridad

Registro de eventos de seguridad del núcleo y canarios de pila. Investigación
base: [I-022](../investigacion/externa/I-022.md) (parte 7). Reúne lo que
anotan [pila-sombra](pila-sombra.md), [memoria](memoria.md),
[llamadas](llamadas.md) y [fallos](fallos.md), y lo deja leer a quien tenga
el recurso de seguridad; qué hacer con un evento lo decide el programa que lo
lee ([D-021](../decisiones/D-021.md)).

## Qué hace y qué promete

### Anillo de eventos (`seguridad/mod.rs`)
- 1024 eventos `EventoSeguridad` (64 bytes, en `comun::llamadas`) en memoria
  estática, sin candados: cada evento toma su secuencia con `fetch_add` y su
  ranura lleva un sello (secuencia + 1) que dice si ya está completo. Se puede
  anotar desde cualquier contexto y leer en paralelo; cuando el anillo da la
  vuelta los eventos viejos se pierden y `eventos_descartados` lo dice.
- Cada evento lleva secuencia, instante monotónico, tipo, CPU, proceso e
  hilo (0 si no había) y tres datos. Tipos (`evento_seguridad`), con sus datos:

| Tipo | Quién lo anota | datos[0], datos[1], datos[2] |
|---|---|---|
| `PILA_SOMBRA` (1) | `fallos::excepcion` (#CP) | código de #CP (con `EN_NUCLEO` si fue en el núcleo), rip, SSP |
| `SMEP` (2), `SMAP` (3), `NX` (4) | `memoria::fallo` | código de #PF, rip, dirección |
| `W_X` (5) | `memoria` (mapear, proteger, tablas del núcleo) | permisos pedidos, dirección, largo |
| `SIN_DERECHOS` (6) | `llamadas::despacho` | número de llamada, rdi, rsi |
| `FALLO_PROGRAMA` (7) | `fallos::programa` | vector, rip, dirección |
| `CAMBIO_PRIVILEGIADO` (8) | `llamadas::despacho` | número de llamada, rdi, rsi |
| `CANARIO` (9) | `canario` | 1 = protector del compilador / 2 = pie de pila, dirección de retorno o pila, valor encontrado |
| `PRUEBA` (10) | `SeguridadProbar(EVENTO)` | argumento, 0, 0 |
| `ANCLA` (11) | `llamadas::ancla` ([nucleo-ancla](nucleo-ancla.md)) | máscara nueva, máscara anterior, proceso al que se le cambió |

- Con la protección `W_X` levantada no hay evento `W_X`: solo se anota lo negado.

- Cuentas por tipo, próximo número y descartados salen en `InfoSeguridad`.

### Avisos por paquete
- `SeguridadSuscribir(recurso, puerto, clave)` (como mucho 64 suscripciones)
  hace que cada evento nuevo llegue al puerto como paquete
  `paquete::SEGURIDAD` con `datos = [tipo | cpu << 32, secuencia, proceso, datos[0]]`.
- Los paquetes los manda el hilo del núcleo «seguridad», nunca quien anota:
  se lo despierta si quien anota tiene las interrupciones encendidas (no
  tiene ningún candado); si no, el hilo mira el anillo cada 250 ms. Si el
  puerto ya no acepta paquetes (`EstadoIncorrecto`) la suscripción se quita;
  si está lleno el paquete se pierde y el suscriptor ve el salto de secuencia
  y lee el anillo con `SeguridadLeer`.

### Canarios (`seguridad/canario.rs`)
- **Protector del compilador:** `construir.sh` compila el núcleo con
  `-Z stack-protector=strong` (con `RUSTC_BOOTSTRAP=1`) y
  `--cfg nuvarok_protector_pila`. El canario es el símbolo
  `__stack_chk_guard`; la rotura llama a `__stack_chk_fail`, que anota el
  evento `CANARIO` y detiene el núcleo con la pantalla de fallos (tipo
  «protección») mostrando la dirección de retorno de la función rota.
- **Valor al azar en cada arranque:** `entrada_nucleo` (ensamblador, primera
  instrucción del núcleo) mezcla la semilla del cargador, RDRAND (si CPUID
  lo declara, hasta 32 intentos) y el TSC; el byte bajo queda en 0. Las
  fuentes usadas quedan en `canario::FUENTES`.
- **Canario al pie de cada pila del núcleo:** la palabra más baja de cada
  pila de `zona_nucleo::reservar_pila` lleva `valor_pie()` (derivado del
  canario). `tareas::planificador::cambiar` lo comprueba en la pila del hilo
  que sale, la del que entra y las IST de la CPU; uno roto anota el evento y
  detiene el núcleo diciendo qué pila, de qué hilo y qué valor tenía.

### Llamadas (`llamadas/seguridad.rs`)

| Nº | Llamada | Qué hace |
|---|---|---|
| 242 | `SeguridadLeer(recurso, desde, *EventoSeguridad, capacidad)` | Copia eventos con secuencia ≥ `desde` (hasta 256); `rdx` = siguiente |
| 243 | `SeguridadSuscribir(recurso, puerto, clave)` | Suscribe el puerto; devuelve el próximo número |
| 244 | `SeguridadInfo(recurso, *InfoSeguridad)` | Estado de las protecciones (`info_seguridad::*`) |
| 245 | `SeguridadProbar(recurso, prueba, argumento)` | Pruebas de `prueba_seguridad::*` |
| 246 | `HiloPilaSombra(hilo, *InfoPilaSombra)` | Pila sombra de usuario de un hilo (derecho `LEER`) |

Las cuatro primeras exigen un recurso `TipoRecurso::Seguridad` (13) o el raíz;
con otro devuelven `SinDerechos`.

`SeguridadProbar`:
- `CANARIO` cuenta las palabras con el canario en el marco de una función
  protegida.
- `CANARIO_PILAS` comprueba el pie de todas las pilas.
- `PILA_SOMBRA_NUCLEO` lee la pila sombra propia y devuelve el SSP con el
  bit 63 apagado: entero, una dirección del núcleo se lee como código de
  error ([E-052](../errores/E-052.md)); quien lo recibe pone el bit
  (`NoSoportado` sin pila sombra del núcleo).
- `VOLCADO` devuelve una manija de memoria de solo lectura con un volcado de
  prueba ([volcado](volcado.md)).
- `EVENTO` anota un evento `PRUEBA`.
- `FALLO_CANARIO` y `FALLO_PILA_SOMBRA` detienen el núcleo a propósito; solo
  valen con la opción de arranque `probar_fallo=canario` o
  `probar_fallo=pila_sombra` (si no, `SinDerechos`).

## Se toca libremente
Capacidad del anillo, período del hilo, límite de suscripciones, textos del
registro y la lista de pruebas (agregando números nuevos al final).

## No tocar sin revisar
- `nucleo/src/main.rs#entrada_nucleo` (protegida en [nucleo](nucleo.md)):
  elige el canario antes de cualquier función de Rust; el código de Rust
  empieza en `arrancar_nucleo`.
- `nucleo/src/seguridad/canario.rs#__stack_chk_guard` y `#__stack_chk_fail`.
- `nucleo/src/seguridad/mod.rs#anotar`: sin candados ni memoria dinámica.
- `nucleo/src/llamadas/despacho.rs` (protegida en [llamadas](llamadas.md)):
  la anotación de cada llamada y la lista `PRIVILEGIADAS`.

## Dónde tener más cuidado
- Nada que corra antes de `entrada_nucleo` ni en ella puede ser una función
  de Rust protegida.
- `__stack_chk_fail` y la comprobación del pie corren con memoria pisada: no
  confiar en datos de la pila rota; anotan con `registrar_sin_avisar`.
- Quien anota no despierta al hilo si tiene las interrupciones apagadas
  (podría tener un `Candado` del planificador).
- Un evento por cada `SinDerechos` puede llenar el anillo si un programa
  insiste: el anillo pisa los viejos y lo cuenta, nunca bloquea.

## Pruebas
Sección «seguridad» de `inicio`:
- «SeguridadInfo»: protector compilado, canario elegido al azar, canario al
  pie, y pila sombra del núcleo y de usuario encendidas si la CPU la declara.
- «Recurso de otro tipo»: `SeguridadInfo` con un recurso de registro da
  `SinDerechos` y deja el evento `SIN_DERECHOS` con su número de llamada.
- «SeguridadLeer»: eventos en orden y secuencia siguiente coherente.
- «SeguridadSuscribir»: un evento `PRUEBA` llega como paquete con su
  secuencia y su dato.
- «W^X negado»: mapear RWX se niega y deja el evento `W_X`.
- «Canario del protector»: el marco de una función protegida tiene el canario.
- «Canarios al pie»: todas las pilas intactas y la cuenta sube.
- Con `probar_fallo=canario`, al final de las pruebas el núcleo rompe un
  canario a propósito y debe caer a la pantalla de fallos.
