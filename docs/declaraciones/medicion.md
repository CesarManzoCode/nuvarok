---
id: medicion
tipo: declaracion
capa: base
codigo: nucleo/src/medicion/
depende_de: [comun, sinc, cpu, memoria, reloj, consola, opciones, tareas, objetos, llamadas, fallos]
decisiones: [D-029, D-035, D-045, D-059, D-061, D-065]
errores: [E-011, E-211, E-331, E-453]
zonas_protegidas:
  - ruta: nucleo/src/medicion/pmu/hardware.rs#cargar
    huella: ""
    motivo: "Programa los MSR de la PMU: un valor fuera de la máscara permitida puede generar interrupciones por desborde que el núcleo no atiende, o #GP."
  - ruta: nucleo/src/medicion/traza.rs#registrar
    huella: ""
    motivo: "Camino caliente de las trazas: apagadas deben costar una lectura atómica; el protocolo de secuencia del evento es lo que permite leerlos sin candado."
---

# medicion

Tiempos y cuentas por CPU, contadores de rendimiento del procesador (PMU),
trazas del núcleo y la barra de arriba de la pantalla. Investigación base:
[I-014](../investigacion/externa/I-014.md).

## Qué hace y qué promete

- **Tiempos por CPU**: `contabilizar(cpu, Modo, ns)` suma al acumulador del
  modo (`Usuario`, `Nucleo`, `Interrupcion`, `Inactivo`, `Huesped`; el huésped
  cuenta como usuario hacia afuera). **Cuentas**: `contar(Contador)` con
  `CambiosContexto`, `FallosPagina`, `Ipis`, `VaciadosTlb`. Llamadas e
  interrupciones se leen de donde ya se cuentan (`llamadas::despacho::cantidad`,
  `percpu::interrupciones_atendidas`).
- **Muestreador**: cada CPU tiene un temporizador de 1 s con holgura de 500 ms.
  Compara sus acumuladores con la vez anterior y publica ocupación y reparto en
  milésimas, frecuencia efectiva (`APERF`/`MPERF` por la frecuencia del TSC; solo
  si CPUID 6 ECX bit 0; en AMD, por sus copias de solo lectura si las anuncia) y tasas por segundo. Si nadie contabiliza tiempo,
  la ocupación sale de `planificador::utilizacion`.
- **Barra** (`barra`): las dos filas de arriba, dibujadas por la CPU 0 al
  final de su muestreo (ver el texto de cada fila en el módulo). Mide y muestra su
  propio costo. No dibuja si hay un fallo en curso ni con `barra=no`.
- **PMU** (`pmu`): hasta seis eventos a la vez como objeto `Contadores`
  (`TipoObjeto::Contadores`) de una CPU o de un hilo, en AMD desde la familia 0Fh y en los
  Intel con PMU arquitectural ([I-062](../investigacion/externa/I-062.md), sección 6). `pmu/hardware.rs` sabe
  qué contadores tiene cada CPU y reparte los eventos: en Intel los fijos primero, y un conjunto de hilo se
  reparte de nuevo en cada tipo de núcleo. Un evento se pide con el código del procesador o por su nombre
  (`comun::llamadas::evento_generico`); si ninguna CPU puede con todos, `NoSoportado`. El núcleo agrega `EN`,
  deja `INT` en 0 y, si no se pidió ni `USR` ni `OS`, cuenta ambos. Exclusividad:
  `Ocupado` si dos conjuntos comparten los mismos registros. Se pliegan las
  lecturas módulo el ancho del contador en cada lectura, cambio de hilo y segundo.
- **Trazas** (`traza`): un anillo de 2048 eventos de 32 bytes por CPU, solo
  escrito por su CPU, que se lee sin candados. Nueve categorías con una máscara
  global (opción de arranque `traza=N`, llamada `TrazaControlar`); apagadas, un
  evento cuesta una lectura atómica relajada.
- **Grabación** (`muestreo`; [D-059](../decisiones/D-059.md), [D-065](../decisiones/D-065.md)); formato en
  `comun::medicion`. Se enciende y se apaga con la máquina andando (`MedicionEncender`; 2026-12-29, sin probar en la máquina real), y desde el arranque con las
  opciones `medir` o `seguir_midiendo` (la pone el [cargador](arranque.md) si quedó encendida). Al encender dice los programas
  que ya corren; apagada, sus anillos se devuelven con `SOLTAR`. `PaginaTiempo.medicion` lleva el número de la grabación, con
  el que los programas saben sin entrar al núcleo si se mide y si es otra. Cada CPU tiene un anillo de 8192 registros de 256 bytes que solo ella escribe; lleno, lo
  nuevo se pierde y se cuenta. Graba:
  - una **muestra** cada 2 ms de la función que corre y de quién la llamó, en el núcleo y en el programa, con
    los ciclos, instrucciones, fallos de L2 y de TLB y saltos fallados desde la anterior. Las CPU sin nada
    que hacer no dan muestras;
  - cada **espera** de 50 µs o más, con su pila (`planificador::bloquear`);
  - cada **giro** de 1 µs o más por un candado tomado, con su pila (`sinc::candado`);
  - las **notas** de los programas, dónde quedó cargado cada uno y cuándo termina.
  Además cuenta veces y tiempo de cada llamada, fallo de página, giro, vaciado de TLB e interrupción. Mientras
  graba, la PMU es suya: `ContadoresCrear` da `Ocupado`. Apagada, cada punto cuesta una lectura atómica.
- **Caja** (`traza`; [E-453](../errores/E-453.md); 2026-12-30, sin probar en la máquina real): los anillos de trazas de las 15 primeras CPU viven en el último MiB de la
  región persistente (`comun::medicion::caja`) y se escriben sin caché (`movnti`), porque la caché se pierde en el reinicio. Al apagar o
  reiniciar bien se borra su firma; si al arrancar sigue ahí, la máquina se paró de golpe y su copia se entrega a `inicio`
  (`papel::CAJA_PREVIA`). Mientras se mide se encienden todas las categorías menos la memoria, y cada muestra anota dónde estaba.
- **Latido** (`muestreo::revisar_latido`): si quien graba dio alguno y pasan 40 s sin otro, el núcleo cae a propósito: hilos que se
  esperan entre sí no los nota ninguna otra vigilancia.
- **Llamadas** (`llamadas/medicion.rs`): `MedicionAnotar` (sin recurso), `MedicionEncender`, `MedicionLeer`, `MedicionLlamadas`, `MedicionesCpu`, `MedicionesSistema`,
  `ContadoresCrear`, `ContadoresLeer`, `ContadoresControlar`, `TrazaControlar`,
  `TrazaLeer`, y `DepuradorProbar` (la prueba de la declaración `depurador`);
  todas las demás exigen un recurso `Mediciones`.

### Interfaz (`crate::medicion`)

| Elemento | Qué hace |
|---|---|
| `iniciar(&InfoArranque)` | Guarda los TSC del cargador, lee `barra` y `traza`, comprueba la PMU y APERF |
| `iniciar_cpu()` | En cada CPU: anillo de trazas, PMU detenida, muestreador |
| `marcar_nucleo_listo()` | Fija el fin del arranque del núcleo |
| `contabilizar(cpu, Modo, ns)` | Suma tiempo en un modo |
| `contar(Contador)`, `contar_n(Contador, n)` | Cuenta eventos en esta CPU |
| `al_cambiar_hilo(saliente_id: u64, entrante_id: u64)` | Descarga y carga los contadores de hilo; una lectura atómica si no hay |
| `mediciones_cpu(cpu) -> Option<MedicionesCpu>`, `mediciones_sistema() -> MedicionesSistema` | Lo que entregan las llamadas |
| `arranque_cargador_ns()`, `arranque_nucleo_ns()` | Tiempos de arranque (0 si no se sabe) |
| `tiempos::{tiempo, cuenta, derivados}` | Lectura de acumuladores y derivados por CPU |
| `traza::{registrar, controlar, activas, volcar_cpu, leer, categoria, tipo}` | Trazas |
| `pmu::{Contadores, disponible, plegar_periodico}` | PMU |
| `barra::{dibujar, activa}` | Barra |

Formato de un evento de traza al leerlo con `TrazaLeer` (32 bytes, `u64` en
orden de la máquina): secuencia, TSC, metadatos (bits 0-7 índice de categoría,
8-15 tipo, 16-31 CPU, 32-63 dato extra), dato.

### Reglas
- `contabilizar`, `contar` y `traza::registrar` no toman candados ni piden
  memoria: se pueden llamar desde interrupciones.
- `al_cambiar_hilo` corre con interrupciones apagadas y toma el registro de
  conjuntos antes que el estado de cada uno; nadie espera una llamada remota
  con alguno de ellos tomado.
- `TrazaLeer` consume lo que entrega aunque la copia al programa falle.
- La barra usa un color por fila (límite de `consola::barra_escribir`).

### Anillo de trazas para estadísticas
`traza::estadisticas_anillo(cpu)` da si la CPU tiene anillo y cuántos eventos
se escribieron, leyeron y pisaron, sin esperar candados. Lo usa
[estadisticas](estadisticas.md), que también lee `tiempos` y el planificador.

## Se toca libremente
Los textos y el formato de la barra, los tipos de evento de traza, el periodo
del muestreador, mientras se cumplan las promesas de arriba.

## No tocar sin revisar
- `medicion/pmu/hardware.rs` (`cargar`) y `medicion/traza.rs` (`registrar`): ver los
  motivos arriba.

## Dónde tener más cuidado
- `muestreo` corre dentro de la interrupción del temporizador y con candados tomados: no toma candados, no
  pide memoria y no toca memoria del programa por su dirección (la lee por las tablas y el mapa directo).
- Lo que el núcleo corre con interrupciones apagadas sale en el punto donde las vuelve a encender.
- Un conjunto de contadores de hilo empieza a contar de inmediato si su hilo
  corre ahora en alguna CPU (se carga allí con una llamada a todas las CPU),
  o cuando entre a una; uno de CPU, de inmediato (E-011).
- Cada categoría de traza tiene sus puntos de registro en la pieza que la
  produce (E-012): planificador (cambio de hilo, despertar), `cpu::idt`
  (interrupción e IPI recibida), `cpu::ipi` (IPI enviada), `llamadas::despacho`
  (llamada), `memoria::fallo` (fallo de página), `memoria::tlb` (vaciado),
  `memoria::fisica` (reserva y liberación), `sinc::candado` (espera por el
  camino lento) y `energia::reposo` (estado C). Una categoría nueva no se
  agrega sin su punto de registro.
- Los contadores de 48 bits dan la vuelta en horas a frecuencias altas; el
  plegado por segundo del muestreador evita perder una vuelta.
- Sin quien llame a `contabilizar`, la ocupación sale de la utilización del
  planificador y el reparto usuario/núcleo/interrupciones queda en 0.
- El estado C de `MedicionesCpu` queda en 0: lo conoce la pieza de energía.

## Pruebas
Prueba real en la máquina de César (arranque desde USB): la barra aparece, se
actualiza cada segundo y su costo es de decenas de µs; un programa lee
`MedicionesCpu` y `MedicionesSistema` y los valores concuerdan con la barra;
crea un conjunto de contadores de ciclos e instrucciones sobre su propio hilo y
la razón instrucciones/ciclo es verosímil; activa las trazas del planificador y
lee los eventos de cada CPU.

## Lo que falta
Lo que no es de Zen está escrito el 2026-12-25, sin compilar ni probar.
- Muestras por desborde, PEBS, IBS y registros de saltos (LBR): la interfaz entrega cuentas, no muestras. Los contadores no
  interrumpen; el plegado de cada segundo alcanza para que ninguno dé la vuelta.
- Qué contador admite cada evento en cada modelo: un evento que solo cuenta en uno puede quedar en 0.
- Contadores generales de Intel del noveno en adelante.
- `muestreo` da 0 en los recorridos de tablas fuera de Zen.
