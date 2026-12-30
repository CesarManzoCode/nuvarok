---
id: reloj
tipo: declaracion
capa: base
codigo: nucleo/src/reloj/
depende_de: [nucleo, acpi, memoria, sinc]
decisiones: [D-029, D-035, D-045, D-065]
errores: []
zonas_protegidas:
  - ruta: nucleo/src/reloj/pagina_tiempo.rs
    huella: ""
    motivo: "La leen todos los programas sin entrar al núcleo; el protocolo de secuencia y la disposición de `comun::llamadas::PaginaTiempo` tienen que cambiar juntos con la biblioteca."
  - ruta: nucleo/src/reloj/temporizadores.rs#cola
    huella: ""
    motivo: "Montículo intrusivo sin memoria dinámica que corre dentro de la interrupción; los enlaces, la ficha `cola_cpu` y el orden de las escrituras en `extraer_vencido` sostienen la seguridad de cancelar contra la ejecución en otra CPU."
  - ruta: nucleo/src/reloj/tsc.rs#escala
    huella: ""
    motivo: "El multiplicador y el desplazamiento convierten ciclos en nanosegundos y se publican a los programas; un error de rango desborda en años de encendido."
---

# reloj

Tiempo monotónico, hora de pared, temporizadores sin tic periódico y página de
tiempo compartida. Investigación de base:
[I-008](../investigacion/externa/I-008.md) (parte 12 y 8) e
[I-006](../investigacion/externa/I-006.md) (partes 2 y 13).

## Qué hace y qué promete

Se construye según [D-029](../decisiones/D-029.md), tomando principios de los
grandes y no código ([D-045](../decisiones/D-045.md)); todo fallo se registra
completo ([D-035](../decisiones/D-035.md)). Sin coma flotante: solo enteros, con
128 bits para las multiplicaciones de escala.

### Orden de uso
1. `acpi::iniciar` y la memoria.
2. `reloj::iniciar()` en la CPU de arranque.
3. En cada CPU, con su APIC local ya iniciado, `reloj::iniciar_cpu()` (la de
   arranque primero). Mientras espera a una secundaria, la de arranque llama en
   bucle a `reloj::atender_sincronizacion_tsc()`, hasta que `reloj::cpus_medidas()`
   cuenta a esa CPU: lo hace `cpu::smp` antes de arrancar la siguiente. Con todas
   arrancadas, `reloj::declarar_tsc()` decide y lo deja en el registro.
4. Suspensión a RAM (S3): `reloj::suspender()` al dormir, `reloj::reanudar()`
   en la CPU de arranque al despertar y `reloj::reanudar_cpu()` en cada
   secundaria (ver «Suspensión y reanudación»).

### Monotónico y pared (`reloj`)
- `monotonico() -> Instante`: ns desde que arrancó el reloj; nunca retrocede.
  Sale del TSC (`ns_base + ((tsc − tsc_base) × multiplicador) >> desplazamiento`).
  Si el TSC no es invariante sale del HPET de 64 bits; sin él, de `respaldo`, que
  extiende a 64 bits el HPET de 32 o el temporizador PM y se lee solo antes de
  cada vuelta (2026-12-25: está escrito, sin probar en la máquina real). Con el TSC
  confiable no recuerda nada: en cada CPU solo avanza, y contra la de arranque se
  comprobó que ninguna ve la hora de la otra por delante de la suya; si no lo es,
  un máximo global lo garantiza entre CPU.
- `pared() -> i64`: ns desde 1970 UTC. Se toma del RTC al iniciar (resolución de
  un segundo) como un desplazamiento sobre el monotónico.
- `fijar_pared(ns) -> Result<(), Error>`; `ajustar_pared(ppb) -> Result<(), Error>`
  (corrección suave de velocidad, hasta ±500 ppm, sin saltos); `sincronizar_rtc()`
  escribe la hora de pared en el RTC, redondeada al segundo (el chip conserva su
  fase). Lo pide un programa con `RelojParedGuardar` y el recurso `Reloj`; no
  duerme y toma los candados de la hora y del CMOS uno tras otro.
- `frecuencia_tsc() -> u64` (0 hasta calibrar), `tsc_a_ns(ciclos)` y
  `ns_a_tsc(ns)` (duraciones, no instantes), `instante_de_tsc(tsc)` (una lectura
  absoluta de TSC a ns), `esperar_ns(ns)`, `tsc_confiable() -> bool`,
  `escala_actual() -> Escala`.

### TSC (`reloj::tsc`)
- Calibración contra el HPET o, si no hay, contra el temporizador PM de ACPI a
  3.579545 MHz: siete ventanas de unos 10 ms con interrupciones apagadas, cada
  una con el TSC leído antes y después de la lectura de referencia, y se toma la
  mediana. Una dispersión mayor de una milésima se avisa. Lo medido se compara con
  lo que anuncia el procesador (CPUID 0x15 y 0x16, o los MSR de Silvermont y
  Airmont); si no hay con qué medir, vale lo anunciado
  ([I-061](../investigacion/externa/I-061.md)).
- Sin TSC invariante, `esperar_ns` cuenta con el contador de referencia.
- Escala: se elige el mayor desplazamiento (hasta 63) con multiplicador menor
  que 2⁶³; el producto cabe en 128 bits y el resultado en 64 durante décadas.
- Sincronía entre CPU: protocolo de ida y vuelta con atómicos entre la CPU que
  se inicia (destino) y la de arranque (origen), con 512 rondas y la de menor
  ida y vuelta. En ninguna ronda puede verse la hora retroceder de una CPU a la
  otra (t1 > t2 o t2 > t3): si pasa, el TSC no es confiable aunque el desfase
  estimado quede bajo el umbral. Desfase mayor de 256 ciclos: se corrige con el MSR TSC_ADJUST si
  existe (CPUID 7, EBX bit 1) y si no se guarda un desfase por CPU que
  `leer_corregido` resta; en ese caso los programas no pueden leer el TSC
  directo (`tsc_confiable = 0`). En Zen 3 no hay TSC_ADJUST
  ([I-008](../investigacion/externa/I-008.md)).
- Al volver de S3 (solo para `reloj::suspension`): `continuar_desde(objetivo)`
  hace que el TSC de la CPU de arranque siga desde un valor (TSC_ADJUST si
  existe, si no escribiendo IA32_TSC, MSR 0x10) y comprueba que la lectura
  siguiente quede entre ese valor y 1 ms más; `sincronizar_al_reanudar()`
  alinea una secundaria con la de arranque por hardware (ver abajo).
- `tsc_confiable` es 1 solo si el TSC es invariante, ninguna comprobación
  halló un problema y todas las CPU secundarias ya se verificaron. Lo decide una
  CPU a la vez, para que la última escritura cuente lo que hallaron todas.
- El registro del arranque dice si quedó confiable y con qué números: invariante,
  CPU medidas bien y cuántas hay, desfase máximo, retroceso máximo e ida y vuelta.
  Cada CPU que no se pudo medir o quedó mal tiene además su propia línea.

### HPET (`reloj::hpet`)
Mapeado sin caché, contador en cero y corriendo, comparadores sin interrupciones
y modo heredado apagado. `leer_contador()`, `periodo_fs()`, `frecuencia_hz()`,
`nanosegundos()`, `disponible()`, `contador_64()`, `mascara_contador()`. Al
volver de S3, `reanudar(ns)` (solo para el reloj) repite la misma
configuración con el contador cargado con el equivalente a `ns` redondeado
hacia arriba; si el HPET ya no responde, cambió de periodo o no avanza, queda
detenido y sin usar (`disponible()` da `false`).

### Relevo (`reloj::relevo`)
Despierta con el HPET a las CPU cuyo temporizador del APIC se detiene en el reposo hondo ([E-332](../errores/E-332.md),
[I-062](../investigacion/externa/I-062.md)). `disponible()`, `iniciar()`, `entrar()` antes de reposar, `salir()` después y `reanudar()`
tras S3. Usa el comparador 0 en reemplazo de las IRQ 0 y 8; con ARAT no se enciende. Falta el relevo por una entrada propia del IOAPIC
o por mensaje: donde el HPET no admite el reemplazo, los estados que detienen el APIC no se usan. Escrito el 2026-12-25, sin
compilar ni probar.

### RTC (`reloj::rtc`)
Puertos 0x70/0x71; nunca se toca el bit que apaga las NMI. Espera a que baje
UIP y lee hasta que dos lecturas coincidan; BCD o binario y 12 o 24 h según el
registro B; siglo desde el campo CENTURY de la FADT (sin él, 70..99 es 19xx y 00..69
es 20xx). Se interpreta en UTC. `leer()`, `segundos_desde_1970()`, `fijar(segundos)`
(1970 a 2099), calendario gregoriano propio (`a_segundos`, `desde_segundos`) y
alarma: `programar_alarma(segundos_desde_ahora)`, `cancelar_alarma()`,
`alarma_disparada()`. Sin registro de alarma del día en la FADT la alarma no
pasa de 24 horas. El bit RTC_EN de PM1 es de energía.

### Temporizadores (`reloj::temporizadores`)
- `Temporizador::new()` (constante), `armar(plazo, holgura_ns, funcion: fn(usize), dato)`,
  `cancelar() -> bool`, `armado() -> bool`.
- Cola por CPU en la que se inserta en la CPU actual; la función se ejecuta en
  esa CPU. Montículo de emparejamiento intrusivo ordenado por plazo duro
  (`plazo + holgura`): armar, cancelar y disparar no piden memoria.
- El APIC se programa en modo "una vez" para el plazo duro del primero; si es
  lejano programa el máximo y reprograma al vencer. Al despertar se ejecutan
  también todos los que ya pasaron de su plazo (coalescencia). Nunca se dispara
  antes del plazo.
- `interrupcion()` (la llama el despacho del vector 0xE0, que hace el EOI)
  ejecuta los vencidos con el candado suelto (como mucho 128 por interrupción) y
  reprograma.
- `cancelar` es seguro contra la ejecución en otra CPU: espera a que termine
  (salvo que se llame desde la propia función). No se llama con un candado que
  la función necesite. La función no puede liberar su propio temporizador. El
  dueño lo mantiene en una dirección fija mientras esté armado (`Arc` o
  estático); `Drop` lo cancela.
- Contadores: `disparos(cpu)`, `disparos_total()`, `interrupciones_atendidas(cpu)`;
  `proximo_limite()` para que el reposo sepa cuánto puede dormir; `frecuencia_apic()`.
- La frecuencia del temporizador del APIC se mide contra el TSC una vez (cinco
  ventanas de 10 ms, mediana) en la primera CPU y las demás la reutilizan.

### Página de tiempo (`reloj::pagina_tiempo`)
Una página en ceros (`reservar_pagina_cero`) con `comun::llamadas::PaginaTiempo`. Su campo `medicion` lo escribe
[medicion](medicion.md): el número de la grabación en curso, 0 si no se mide.
Secuencia impar mientras se escribe y par al terminar, con barreras. Se escribe
al calibrar, al cambiar el desplazamiento de pared, al consolidar la corrección
de velocidad (una vez por segundo mientras haya una) y cuando cambia la
confianza del TSC. `marco_fisico() -> DirFisica` es lo que cada proceso mapea de
solo lectura. La página lleva el desplazamiento de pared sin la corrección fina
del último segundo.

### Suspensión y reanudación (`reloj::suspension`)
Escrito el 2026-12-19. Contrato que pide `energia` (ver su declaración). En
S3 el TSC de todas las CPU, el HPET y el APIC local vuelven a su estado de
encendido. El monotónico no cuenta el tiempo dormido: sigue desde lo anotado
al dormir, igual que el TSC que ve el núcleo, para que ningún plazo medido con
él vea un salto hacia atrás (la vigilancia de los candados de `sinc` y las
esperas que cruzan la suspensión, como la de una CPU en `ipi::llamar_en`).
Ninguna de las tres funciones hace llamadas remotas ni duerme.

- `suspender()`: en la CPU de arranque, con IF = 0 y las demás estacionadas.
  Solo anota el TSC de esa CPU y el mayor monotónico que pudo haber visto
  cualquier CPU (el valor actual calculado sin tocar el último devuelto y el
  máximo global). No cambia nada: si al final no
  se duerme, el reloj sigue igual. Antes de `iniciar` no hace nada.
- `reanudar() -> Result<(), Error>`: en la CPU de arranque, con IF = 0, el
  APIC local ya iniciado y las demás todavía dormidas.
  1. El HPET, si estaba en uso, vuelve con el contador en el monotónico
     anotado. Si no vuelve se registra el error y se deja de usar.
  2. El TSC sigue desde lo anotado (`tsc::continuar_desde`) y la escala se
     ancla ahí (`tsc_base` = TSC anotado, `ns_base` = monotónico anotado,
     mismo multiplicador): el monotónico sigue desde lo anotado. Si la CPU no
     deja escribir el TSC, se registra el error y la escala se ancla en el
     TSC actual: el monotónico sigue igual, pero lo que el núcleo midió con
     el TSC crudo a través de la suspensión no vale.
  3. La fuente del monotónico se vuelve a decidir con la regla de `iniciar`:
     sin TSC invariante ni HPET de 64 bits, `respaldo`; sin nada de eso, el TSC
     (se avisa).
  4. Las CPU verificadas vuelven a 0: los programas no leen el TSC directo
     hasta que cada secundaria se alinee de nuevo.
  5. La hora de pared se vuelve a leer del RTC, pero nunca queda antes de la
     que había al dormir (lo dormido no puede ser negativo). La corrección de
     velocidad sigue. Si el RTC no se puede leer, se avisa y la hora sigue
     desde la de antes de dormir, sin contar lo dormido.
  6. Se vuelve a publicar la página de tiempo y se rearma el temporizador del
     APIC de esa CPU (`temporizadores::iniciar_cpu`, que reutiliza la frecuencia medida al
     arrancar) para
     sus temporizadores pendientes, cuyos plazos siguen valiendo.
  Falla con `EstadoIncorrecto` sin `suspender` previo o fuera de la CPU de
  arranque, y con el error del temporizador del APIC si no se pudo rearmar.
- `reanudar_cpu() -> Result<(), Error>`: en cada secundaria al volver, IF = 0,
  APIC local ya iniciado, mientras la de arranque llama en bucle a
  `atender_sincronizacion_tsc`. Mide el desfase con el protocolo del arranque
  (sobre el TSC corregido: el desfase por software del arranque se conserva,
  así el TSC crudo vuelve a la misma relación con la de arranque y no
  retrocede) y lo corrige por hardware: con TSC_ADJUST si existe; si no,
  escribiendo IA32_TSC con `TSC − desfase + sesgo`, donde el sesgo (lo que
  la escritura tarda en surtir efecto) se estima con lo que queda tras cada
  escritura; hasta 4 escrituras, mientras pase del umbral o se vea retroceder la
  hora entre las dos CPU. Si sigue por encima de `UMBRAL_DESFASE`, se
  suma al desfase por software y el TSC deja de ser confiable. Se alinea
  aunque el TSC no sea invariante. Después cuenta la CPU como verificada,
  rearma su temporizador del APIC y vuelve a publicar la página. Falla con
  `EstadoIncorrecto` en la CPU de arranque o antes de `iniciar`, y con el
  error de la medición si nadie atendió en 50 ms (sin alinear, su TSC
  quedaría horas atrás de lo que el núcleo ya vio).

## Se toca libremente
Los cuerpos de las funciones, mientras cumplan estos contratos y los de
[nucleo](nucleo.md): los umbrales, el número de ventanas y de rondas.

## No tocar sin revisar
- `pagina_tiempo.rs`: la disposición y el protocolo los comparten los programas.
- `temporizadores.rs#cola`: el montículo intrusivo. Reglas: los enlaces solo se
  tocan con el candado de la cola donde está el temporizador; `cola_cpu` cambia
  siempre con ese candado y funciona de ficha de propiedad de `plazo`, `limite`,
  `funcion` y `dato`; `extraer_vencido` escribe `corriendo_en` antes de
  `cola_cpu`.
- `tsc.rs#escala`: `calcular_escala`.

## Dónde tener más cuidado
- Una CPU secundaria mide su TSC apenas está en línea y se rinde a los 50 ms si
  nadie la atiende; con una sola que se rinda, ningún programa lee la hora sin
  entrar al núcleo y `monotonico` usa el máximo global. Arrancar cada CPU tarda más
  de 10 ms: atenderlas recién al final llega tarde. Así estaba hasta el 2026-12-23;
  que fuera eso lo que dejó al TSC sin declarar en la máquina real se dedujo del
  código.
- Orden de candados: la hora de pared (`PARED`) antes que la escritura de la
  página de tiempo; la cola de una CPU antes de nada del APIC; los candados de
  ioapic, del CMOS y de la escala son hojas. Nunca se cancela el temporizador de
  consolidación mientras se tiene `PARED`.
- Las interrupciones deben estar apagadas durante la calibración y la
  sincronía; los bucles tienen tope de tiempo para no colgar el arranque con un
  contador que no avanza.
- Suposiciones sobre otras piezas: la CPU de arranque es el índice 0 de
  `percpu`; `temporizador_divisor(1)` pone divisor 1; `leer_tsc()` es ordenado;
  `percpu::cantidad()` cuenta las CPU que participan.
- `iniciar` no se puede repetir (devuelve `YaExiste`); al volver de S3 se usa
  `reanudar` y `reanudar_cpu`, nunca `iniciar` ni `iniciar_cpu` desde fuera.
- Escribir IA32_TSC es válido en anillo 0 en todo x86_64; bajo un hipervisor
  que no lo permita daría #GP al despertar. Si la escritura no surte efecto
  entera, la CPU de arranque lo detecta (`Hardware`, se registra) y las
  secundarias caen en el desfase por software.
- Al volver de S3, entre `reanudar` y la última `reanudar_cpu` solo corre la
  CPU de arranque (y la secundaria que se está reponiendo); el TSC no es
  confiable para los programas en ese tramo.

## Lo que falta
- El temporizador por TSC-deadline se detecta y no se usa: se usa el modo «una vez».

## Pruebas
- `inicio` muestra en pantalla la frecuencia del TSC, el HPET, la hora UTC, el
  desfase máximo medido y, tras armar temporizadores con y sin holgura, cuántas
  interrupciones y cuántos disparos hubo por CPU (menos interrupciones que
  disparos prueba la coalescencia).
- Comparar `monotonico()` en dos CPU a la vez: la diferencia no debe pasar de
  unos cientos de nanosegundos.
- Fijar la hora, apagar la máquina, y comprobar al encender que el RTC la guardó.
- Suspender a RAM y despertar: el monotónico sigue desde el valor de antes de
  dormir en todas las CPU, el TSC crudo de cada CPU no retrocede, el desfase
  medido de cada secundaria queda bajo 256 ciclos (en Zen 3, con IA32_TSC),
  la hora de pared salta lo dormido, los temporizadores pendientes se
  disparan y ninguna espera vigilada da un bloqueo falso.

Fecha de esta declaración: 2026-12-19; actualizada el 2026-12-23 (atención de cada
CPU al arrancar, retroceso entre CPU y registro del resultado) y el
2026-12-25 (`respaldo` y frecuencia anunciada): está escrito, sin probar en la máquina real.
