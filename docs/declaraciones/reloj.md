---
id: reloj
tipo: declaracion
capa: base
codigo: nucleo/src/reloj/
depende_de: [nucleo, acpi, memoria, sinc]
decisiones: [D-029, D-035, D-045]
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
   bucle a `reloj::atender_sincronizacion_tsc()`.

### Monotónico y pared (`reloj`)
- `monotonico() -> Instante`: ns desde que arrancó el reloj; nunca retrocede.
  Sale del TSC (`ns_base + ((tsc − tsc_base) × multiplicador) >> desplazamiento`).
  Si el TSC no es invariante y hay HPET de 64 bits, sale del HPET. Con el TSC
  confiable se garantiza no retroceder en cada CPU y las CPU difieren como
  mucho `UMBRAL_DESFASE` ciclos (256); si no, un máximo global lo garantiza
  entre CPU.
- `pared() -> i64`: ns desde 1970 UTC. Se toma del RTC al iniciar (resolución de
  un segundo) como un desplazamiento sobre el monotónico.
- `fijar_pared(ns) -> Result<(), Error>`; `ajustar_pared(ppb) -> Result<(), Error>`
  (corrección suave de velocidad, hasta ±500 ppm, sin saltos); `sincronizar_rtc()`
  escribe la hora de pared en el RTC.
- `frecuencia_tsc() -> u64` (0 hasta calibrar), `tsc_a_ns(ciclos)` y
  `ns_a_tsc(ns)` (duraciones, no instantes), `instante_de_tsc(tsc)` (una lectura
  absoluta de TSC a ns), `esperar_ns(ns)`, `tsc_confiable() -> bool`,
  `escala_actual() -> Escala`.

### TSC (`reloj::tsc`)
- Calibración contra el HPET o, si no hay, contra el temporizador PM de ACPI a
  3.579545 MHz: siete ventanas de unos 10 ms con interrupciones apagadas, cada
  una con el TSC leído antes y después de la lectura de referencia, y se toma la
  mediana. Una dispersión mayor de una milésima se avisa.
- Escala: se elige el mayor desplazamiento (hasta 63) con multiplicador menor
  que 2⁶³; el producto cabe en 128 bits y el resultado en 64 durante décadas.
- Sincronía entre CPU: protocolo de ida y vuelta con atómicos entre la CPU que
  se inicia (destino) y la de arranque (origen), con 64 rondas y la de menor
  ida y vuelta. Desfase mayor de 256 ciclos: se corrige con el MSR TSC_ADJUST si
  existe (CPUID 7, EBX bit 1) y si no se guarda un desfase por CPU que
  `leer_corregido` resta; en ese caso los programas no pueden leer el TSC
  directo (`tsc_confiable = 0`). En Zen 3 no hay TSC_ADJUST
  ([I-008](../investigacion/externa/I-008.md)).
- `tsc_confiable` es 1 solo si el TSC es invariante, ninguna comprobación
  halló un problema y todas las CPU secundarias ya se verificaron.

### HPET (`reloj::hpet`)
Mapeado sin caché, contador en cero y corriendo, comparadores sin interrupciones
y modo heredado apagado. `leer_contador()`, `periodo_fs()`, `frecuencia_hz()`,
`nanosegundos()`, `disponible()`, `contador_64()`, `mascara_contador()`.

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
Una página en ceros (`reservar_pagina_cero`) con `comun::llamadas::PaginaTiempo`.
Secuencia impar mientras se escribe y par al terminar, con barreras. Se escribe
al calibrar, al cambiar el desplazamiento de pared, al consolidar la corrección
de velocidad (una vez por segundo mientras haya una) y cuando cambia la
confianza del TSC. `marco_fisico() -> DirFisica` es lo que cada proceso mapea de
solo lectura. La página lleva el desplazamiento de pared sin la corrección fina
del último segundo.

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
- Tras salir de la suspensión S3 el TSC se reinicia; esta pieza no cubre la
  reanudación y `iniciar` no se puede repetir (devuelve `YaExiste`).

## Pruebas
- `inicio` muestra en pantalla la frecuencia del TSC, el HPET, la hora UTC, el
  desfase máximo medido y, tras armar temporizadores con y sin holgura, cuántas
  interrupciones y cuántos disparos hubo por CPU (menos interrupciones que
  disparos prueba la coalescencia).
- Comparar `monotonico()` en dos CPU a la vez: la diferencia no debe pasar de
  unos cientos de nanosegundos.
- Fijar la hora, apagar la máquina, y comprobar al encender que el RTC la guardó.
