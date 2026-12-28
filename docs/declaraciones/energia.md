---
id: energia
tipo: declaracion
capa: base
codigo: nucleo/src/energia/
depende_de: [nucleo, comun, acpi, cpu, reloj, memoria, sinc, tareas, objetos, llamadas, registro, efi, aparatos, azar, pila-sombra, virtualizacion]
decisiones: [D-011, D-029, D-035, D-045, D-061]
errores: [E-332]
zonas_protegidas:
  - ruta: nucleo/src/energia/suspension.rs#ensamblador
    huella: ""
    motivo: "`nuvarok_energia_guardar_y_llamar` y `nuvarok_energia_reanudar_64` dependen de la disposición de `ContextoCpu` (registros en los desplazamientos 0 a 48, primer campo) y del contrato de entrada del trampolín de `cpu`; un desplazamiento mal puesto despierta con la pila de otro."
  - ruta: nucleo/src/energia/suspension.rs#secuencia
    huella: ""
    motivo: "El orden de `suspender`, `coordinar`, `entrar_s3`, `reanudar_en_rust` y `reanudar_secundarias` es el que exige ACPI y la arquitectura: `_PTS` antes de estacionar, caché vaciada antes de SLP_EN, `cpu::reanudar_esta_cpu` antes de tocar GS, XCR0 después de CR4, la CR3 con PCID al final, `_WAK` después de despertar las secundarias. Cualquier cambio de orden se prueba con una suspensión real. Revisada el 2026-12-20 al agregar el modo S4 (`secuencia_instantanea`): en S4 la misma secuencia llama a `hibernacion::tomar_instantanea` en vez de `entrar_s3`, no arma la alarma y, al volver por la imagen restaurada, marca `RESTAURADA` y vuelve a encender la IOMMU después de `reloj::reanudar`; el orden de S3 no cambió. Revisada el 2026-12-25: en el hilo, el controlador embebido deja de atender eventos después de `_PTS` y sigue después de `_WAK`; sin controlador embebido no hace nada."
  - ruta: nucleo/src/energia/reposo.rs#entrar
    huella: ""
    motivo: "Entrar a un estado C sin perder la interrupción que despierta: `sti` justo antes de `hlt`/`mwait`, MWAIT con ECX = 1 solo si la CPU lo anuncia, y la lectura del puerto con IF = 0 seguida de la del temporizador PM."
---

# energia

Reposo de las CPU (estados C), frecuencia del procesador (CPPC o estados P),
apagado (S5), reinicio, suspensión a RAM (S3), hibernación (S4, con su
propia declaración: [hibernacion](hibernacion.md)), eventos de ACPI (SCI,
eventos fijos, GPE, notificaciones) y temperatura. Investigación de base:
[I-013](../investigacion/externa/I-013.md) y, para los demás procesadores, [I-062](../investigacion/externa/I-062.md).

Son los mecanismos. La política (qué perfil de frecuencia, qué hacer con los
botones, la tapa y la inactividad) vive en modo usuario, en el servicio
[politica-energia](politica-energia.md), que usa las llamadas de abajo.

## Qué hace y qué promete

Se construye según [D-029](../decisiones/D-029.md), con principios de los
grandes y sin su código ([D-011](../decisiones/D-011.md),
[D-045](../decisiones/D-045.md)). Todo fallo se registra completo
([D-035](../decisiones/D-035.md)): los que pasan con las demás CPU detenidas o
después de despertar de S3 se muestran con la pantalla de fallo.

### Orden de uso
1. `acpi::iniciar` y el intérprete AML, la memoria, `reloj::iniciar` (y
   `reloj::iniciar_cpu` en cada CPU), `cpu::ioapic::iniciar`, el arranque de
   las secundarias y `tareas::iniciar`.
2. `energia::iniciar()` en la CPU de arranque, en contexto de hilo (no de
   interrupción): registros de la FADT, apagado, tablas de estados C de cada
   CPU, forma de control de frecuencia, temperatura, IOAPIC para S3,
   contextos de suspensión, eventos (modo ACPI, GPE, SCI, hilo «energia») y
   `iniciar_cpu` en todas las CPU por llamada remota. Si una parte falla la
   registra, sigue y devuelve el primer error.
3. `energia::reposo(esperado_ns)` funciona desde antes de `iniciar` (C1 por HLT).

### Archivos
- `mod.rs`: `iniciar`, `iniciar_cpu`, `estadisticas`, `info`, reexportes.
- `registros_acpi.rs`: PM1 (estado, habilitación, control), bloques GPE,
  temporizador PM, registros de hardware reducido, paso a modo ACPI y
  escritura del estado de reposo. Las direcciones derivadas se arman una vez
  y se leen al iniciar (quedan mapeadas antes de usarlas en una interrupción).
- `reposo.rs`: estados C de la tabla propia del modelo, de `_CST` o de `_LPI`;
  elección por tiempo esperado e historial de despertares; entrada sin perder
  interrupciones; cuentas por CPU.
- `reposo_intel.rs`: tabla de estados MWAIT de cada modelo de Intel, y los
  registros donde el procesador cuenta sus residencias.
- `frecuencia.rs`: política del usuario, gobernador por CPU con temporizador de
  1 ms, impulso, tope por calor, y CPPC por MSR o estados P de AMD.
- `frecuencia/intel.rs`: HWP y SpeedStep. `frecuencia/acpi.rs`: `_CPC` (con
  canales PCC) y `_PSS`.
- `termico.rs`: avisos térmicos de Intel, zonas térmicas de ACPI y freno.
- `hfi.rs`: tabla con lo que rinde cada núcleo de los Intel híbridos.
- `rapl.rs`: energía gastada y límites de potencia.
- `apagado.rs`: S5 y reinicio (con `efi` de respaldo).
- `suspension.rs`: S3 completo, y la misma secuencia en modo S4 para la
  instantánea de la hibernación (`tomar_turno`, `nueva_generacion`,
  `secuencia_instantanea`, `datos_reanudacion`, `instantanea_disponible`).
- `hibernacion.rs`: S4 (declaración [hibernacion](hibernacion.md)).
- `plataforma.rs`: copia de los IOAPIC y participantes de la suspensión.
- `eventos.rs`: SCI, eventos fijos, GPE, notificaciones del AML, suscripciones.
- `generador.rs`: aparatos generadores de eventos (ACPI0013).
- `reposo_activo.rs`: suspensión en S0 de baja energía.
- `temperatura.rs`: temperatura del procesador en AMD (desde la familia 10h) e
  Intel, y el único acceso del núcleo al par
  índice/dato SMN de la raíz (`leer_smn`).

### Interfaz con el resto del núcleo
- `reposo(esperado_ns: u64)`: la llama el hilo inactivo con las
  interrupciones apagadas; vuelve con ellas habilitadas.
- `estadisticas(cpu) -> Option<EstadisticasCpu>`: estados C (tipo, latencia,
  entradas, tiempo, intercepciones), estado actual, último pedido del
  gobernador y temperatura.
- `info() -> InfoEnergia`; `politica()`, `fijar_politica(PoliticaFrecuencia)`.
- `apagar() -> Result<Infallible, Error>`, `reiniciar() -> !`,
  `suspender(Suspension) -> Result<(), Error>`.
- `suscribir() -> Result<Arc<Evento>, Error>`, `leer_eventos() -> Result<u32, Error>`.
- `reclamar_gpe(n, fn(u32, usize), dato)`, `rearmar_gpe(n)`, `soltar_gpe(n)`:
  un GPE de una pieza del núcleo (controlador embebido). La función de la
  dueña corre en la interrupción con el GPE deshabilitado.
- `revisar_notificaciones()`: quien evalúe AML fuera de energía la llama
  para que el hilo «energia» saque las notificaciones (energía es la única
  que llama a `aml::notificaciones`).
- `registrar_puerto_notificaciones(Arc<Puerto>, clave)`: puerto que recibe
  las notificaciones del AML que no son de botones ni tapa.
- `registrar_participante(&'static Participante)`: una pieza con estado de
  hardware que se pierde en S3 (IOMMU, aparatos del núcleo). Sus funciones
  corren en la CPU de arranque, con las interrupciones apagadas y las demás
  CPU estacionadas; no pueden dormir, tomar cerrojos, pedir llamadas remotas
  ni registrar participantes.
- `leer_smn(direccion) -> Result<u32, Error>`, `temperatura_mc()`.

### Llamadas
`llamadas/energia.rs` atiende `EnergiaApagar`, `EnergiaReiniciar`,
`EnergiaSuspender`, `EnergiaFrecuencia`, `EnergiaInfo`,
`EnergiaEventosObtener`, `EnergiaEventos`, `EnergiaMediciones` (290: energía,
límites de potencia, temperatura, frecuencia real, frenadas y residencias;
cambia el límite sostenido o el de ráfaga) y `EnergiaAspm` (252, ahorro de
los enlaces PCIe: declaración [aspm](aspm.md)); todas exigen un recurso con
la parte `Energia`. `HibernacionPreparar`, `HibernacionLeer` y
`HibernacionTerminar` (253 a 255) exigen la parte `Hibernacion` (declaración
[hibernacion](hibernacion.md)). `InfoEnergia.estados_reposo` tiene solo lo
que el núcleo hace: S0, S3 y S5 si el firmware los declara, y S4 si además
la máquina puede tomar la instantánea (`hibernacion::disponible`).

### Estados C
Residencia objetivo = 10 × latencia de `_CST` (C2 desde 180 µs y C3 desde
3,5 ms en la máquina de César): lo que tarda en salir no pasa de un 10 % de lo que
se durmió. Era 2 × hasta el 2026-12-23, y un servicio que espera 0,7 ms a la USB
podía caer en C3, que declara 350 µs de salida; el valor nuevo está escrito, sin
probar en la máquina real. Candidato: el más hondo cuya
residencia cabe en el tiempo hasta el próximo temporizador. Historial por CPU
de la duración real de cada reposo, que decae un octavo por muestra; si más
de la mitad de lo reciente cayó en estados más someros que el candidato, se
elige el de la mediana. Antes de C3, en AMD 17h en adelante se mira BM_STS
(si hubo actividad de bus se baja a C2); en los demás se vacía la caché. Sin
`_CST` hay un solo C1 (MWAIT 0 o HLT). Monitor de MWAIT: la marca de
reprogramar de la CPU.

Los estados salen, por orden: de la tabla propia del modelo (Intel), de `_CST` y de `_LPI`. Si el
estado detiene el temporizador del APIC (sin ARAT, de C3 en adelante), el HPET despierta a la CPU
(`reloj::relevo`); sin HPET que sirva, ese estado no se usa ([E-332](../errores/E-332.md)).

### Frecuencia
Con qué se pide, por orden: CPPC por MSR (AMD), HWP, SpeedStep por razones, CPPC por `_CPC` (no en Intel), estados P de
AMD desde la familia 17h, `_PSS`, y estados P de las 10h a 16h. Hacia afuera hay dos formas: escala de rendimiento
(`control_frecuencia` 1) o índice de estado P (2). Con HWP el gobernador pone el piso y el procesador elige por encima. En PCC
los pedidos los manda el hilo «frecuencia», juntos y como mucho cada 10 ms. Si el TSC cambia de ritmo con la frecuencia, la
frecuencia no se toca.

En los híbridos cada CPU publica al planificador su capacidad (`topologia::fijar_capacidad`), que después actualiza la tabla de HFI.
Con núcleos iguales que llegan más alto unos que otros se publica la preferencia: en Intel si lo anuncia, en AMD solo con varias
cachés de último nivel.

Política (`PoliticaFrecuencia.modo`): 0 equilibrado (gobernador con margen
5/4 entre el «más bajo no lineal» y el más alto, con impulso), 1 rendimiento
(todo en el más alto, con impulso), 2 ahorro (gobernador sin margen, tope en
el nominal, sin impulso), 3 fija (el valor pedido; con CPPC el impulso queda
encendido si el valor pasa del nominal). La preferencia de energía (EPP) es
la que pide el programa. El gobernador sube de inmediato y baja de a un
octavo. Si al vencer su temporizador la CPU está ociosa, no se rearma y queda lo
último pedido; lo vuelve a armar `energia::al_empezar_trabajo`, que llama `tareas`
cuando la CPU deja su hilo inactivo por otro (2026-12-23: está escrito, sin probar
en la máquina real). Una interrupción que no da trabajo a nadie no lo arma. Al despertar de S3 cada CPU vuelve a activar CPPC y escribe
lo último pedido.

### Calor
El hilo «calor» existe si el firmware declara una zona con temperatura crítica o pasiva, y duerme hasta que avisa. Sobre la pasiva baja el tope
de frecuencia de a 10 puntos por periodo hasta el 20 %, y después detiene el reloj por ratos (`_TSS`). Dos lecturas seguidas sobre la
crítica apagan la máquina. `_PPC` y `_TPC` se releen cuando el firmware avisa.

### Energía gastada
Se cuenta desde la primera vez que alguien la pide: ahí nace el hilo «consumo», que pliega los contadores cada 60 s. Lo que
el procesador no tiene no aparece en `dominios`. Un límite cerrado por el firmware da `EstadoIncorrecto`; en AMD, `NoSoportado`.

### Eventos
La SCI va a la CPU de arranque (línea de la FADT, nivel y activa en bajo
salvo sobrescritura de la MADT). El manejador limpia y anota los eventos
fijos, deshabilita y anota cada GPE activo (por flanco además lo limpia) y
despierta al hilo «energia», que evalúa `\_GPE._Lxx`/`_Exx`, limpia el estado
(nivel) y vuelve a habilitar. En marcha se habilitan los GPE con método que
no son de despertar, más los de botones y tapa (PNP0C0C, PNP0C0E, PNP0C0D).
Botón de encendido (fijo o notificación 0x80 de PNP0C0C): se entrega a los
programas suscritos; si no hay ninguno escuchando, apagado en orden (D-029).
Desde que `inicio` arranca `politica-energia`, el que escucha es ese
servicio y el apagado lo decide él (por omisión, apagar).
Botón de reposo y tapa se entregan; la alarma del reloj también.

Un GPE sin método que nombra un `_PRW` es implícito: notifica 2 a sus
aparatos. Uno atendido 1 000 veces en un segundo queda apagado un segundo, con
aviso. Los aparatos cuyo controlador armó el despertar (`armar_despertador`,
`desarmar_despertador`) se suman a los botones y la tapa al suspender, y sus
GPE con método se habilitan en marcha. Al dormir se suman los puentes de las funciones PCI que
lo piden ([aparatos](aparatos.md), `despertar.rs`). Sin nadie que arme nada, los GPE que
despiertan son los de siempre.

Toda notificación va además a quien tenga abierto el aparato
(`aparatos::acpi::notificar`).

Generadores de eventos (ACPI0013): un hilo por línea de su `_CRS` evalúa `_EVT`
(o `_Exx`/`_Lxx`) y confirma. Con hardware reducido no hay SCI, PM1 ni GPE.

Cada proceso suscrito tiene un evento con `senales::ENERGIA` y una máscara de
pendientes. `EnergiaEventos` limpia la señal y después toma la máscara.
`evento_energia::SUSPENDIENDO` (bit 5, en `comun::llamadas`) avisa que se va a suspender; la siguiente
`EnergiaEventos` del proceso después de leerlo es su conformidad.

Notificaciones del AML que no son de botones ni tapa: al puerto registrado con
`EnergiaNotificaciones(recurso, puerto, clave)`, un paquete de tipo
`paquete::NOTIFICACION_ACPI` (8, en `comun::llamadas`) con `datos[0]` = valor |
segmentos << 8 | truncada << 16 y `datos[1..4]` = los últimos 6 segmentos de
la ruta (4 bytes cada uno).
Las notificaciones 0x00 (comprobar bus), 0x01 (comprobar aparato) y 0x03
(expulsión) de cualquier objeto pasan además a
`aparatos::caliente::notificacion(ruta, valor)` (declaración
[aparatos](aparatos.md)), que revisa o expulsa en su hilo, antes de entregarse
como siempre.

### Apagado y reinicio
S5: `_PTS(5)` (si falla se registra y se apaga igual), demás CPU detenidas,
interrupciones apagadas, GPE apagados y limpios, solo el botón de encendido
habilitado, caché vaciada y SLP_TYP de `\_S5` con SLP_EN. A los 3 s sin
apagarse, `efi::apagar()` (`ResetSystem(EfiResetShutdown)` de UEFI, si el
cargador dejó los servicios de ejecución); si también vuelve, pantalla de
fallo con cada paso y el error de UEFI. Reinicio: demás CPU detenidas,
caché vaciada (el registro sobrevive al reinicio en caliente); registro de
reinicio de la FADT si lo anuncia, 0xCF9 (0x02 y 0x06), 8042 (0xFE),
`efi::reiniciar(false)` (`ResetSystem` en caliente) si hay servicios de
ejecución, y triple falta, cada uno con 500 ms. UEFI va después del hardware
porque depende del código del firmware: sin la tabla de atributos de memoria,
una escritura de `ResetSystem` en sus datos daría un fallo de página antes de
llegar a las formas del hardware. Las llamadas a UEFI pierden el estado
vectorial del hilo de usuario de esa CPU, que ya no vuelve a correr.

### Suspensión a RAM (S3)
`EnergiaSuspender` con estado 3 hace S3; con 0, el reposo activo; con 0xFF, el
que prefiere la máquina; otro devuelve `NoSoportado` (S4 va
por las llamadas de hibernación). Una suspensión y una hibernación no corren
a la vez: las dos toman el mismo turno. Secuencia:
0. Memoria en un respaldo ([memoria](memoria.md)): se pausa (nada más se
   guarda ni se suelta) y se trae lo de los procesos que escuchan los eventos,
   que tienen que contestar aunque el programa del respaldo ya se haya
   detenido. Si algo no vuelve en 10 s se registra y se sigue: en S3 la
   memoria no se pierde. La pausa termina al soltar el turno, en todos los
   caminos.
1. Hilo que pide: aviso `EVENTO_SUSPENDIENDO` a todos los que escuchan salvo
   su propio proceso y espera de su conformidad (5 s). Si vence, se cancela
   con `PlazoVencido`, se registran los procesos que no respondieron y se
   entrega `REANUDADO`.
2. Alarma del reloj si `despertar_segundos` > 0; `_DSW`/`_PSW` de botones y
   tapa; `_PTS(3)`.
3. Llamada remota a todas las CPU: cada secundaria guarda CR0/CR3/CR4/CR8,
   XCR0, EFER, STAR, LSTAR, CSTAR, SFMASK, FS, GS de usuario, TSC_AUX, PAT,
   SPEC_CTRL, XSS, VM_HSAVE_PA (los que existen), DR0–DR3, DR6, DR7, MTRR y
   el estado vectorial vivo; se estaciona (avisa, vacía su caché, gira). La
   de arranque guarda lo mismo, espera a todas (5 s), corre los
   participantes, copia los IOAPIC, llama a `reloj::suspender`, deja
   habilitado solo lo que despierta, instala el trampolín con su entrada,
   pone el vector de 32 bits de la FACS (el de 64 en 0), vacía la caché y
   escribe SLP_TYP y SLP_EN. Si a los 3 s sigue despierta, no durmió.
4. Al despertar: CR3, pila guardada, `cpu::reanudar_esta_cpu`, reposición
   de lo guardado (lo que no coincide se reescribe; las MTRR con su
   procedimiento), frecuencia. Después PIC enmascarado, IOAPIC,
   `reloj::reanudar`, participantes, modo ACPI, eventos en marcha (la causa
   queda en PM1) y cada secundaria con INIT-SIPI-SIPI hacia la misma entrada
   y su contexto (`reloj::reanudar_cpu` en cada una).
5. Hilo: `_WAK(3)`, desarmado de aparatos, alarma cancelada, fin del aviso y
   `REANUDADO` (más `ALARMA_RELOJ` si despertó por el reloj).

Si falla antes de dormir: se deshace en orden inverso, `_WAK(3)` y la llamada
devuelve el error (`PlazoVencido` si una CPU no se estacionó, el del
participante, `Hardware` si la máquina no durmió…) con el detalle en el
registro. Si falla después de despertar: pantalla de fallo.

### Reposo activo (`reposo_activo.rs`)
La suspensión moderna: el sistema sigue en S0 con todo congelado y los
procesadores en su reposo más hondo. `preferido()`: la FADT tiene
LOW_POWER_S0_IDLE, o no hay S3. Secuencia: respaldo en pausa, aviso y
conformidad como en S3, `_DSM` de pantalla apagada, congelar todos los hilos
de usuario, alarma, solo los eventos que despiertan, `_DSM` de sueño y de baja
energía; al despertar, en orden inverso.
- Despiertan: botones (fijos o por aparato), la tapa al abrirse, la alarma (la
  del reloj de tiempo real y además el plazo), un aparato con el despertar
  armado y cualquier interrupción suya. Otro evento se atiende y se vuelve a dormir.
- Coordinador: el PNP0D80 cuyo `_DSM` contesta al UUID de AMD, de Intel o al
  general de Microsoft; cada función, solo si su máscara la anuncia.
- `info()` (`AcpiReposoInfo`): entradas, tiempo y cuánto avanzó el contador
  más hondo de la LPIT. Un contador quieto se avisa: algo no dejó dormir.
- Los procesadores sin `_CST` usan los estados propios de su `_LPI`.

#La medición de cada CPU trae también `nucleo_mc`, la temperatura de su núcleo donde hay sensor
por núcleo (Intel, MSR 0x19C).

## Lo que falta
- GPE de un bloque propio (ACPI0006): sus `_PRW` se avisan y no se atienden.
- AMD: el aviso al controlador de energía del procesador (AMDI000x) que
  permite el estado más hondo es de un controlador que no existe; sin él se
  llega al reposo hondo de los núcleos.
- Quien pone en D3 cada función PCI al suspender es su controlador; el núcleo
  no comprueba las restricciones que da la función 1 del `_DSM`.
- Los estados `_LPI` de los conjuntos de procesadores no se piden.
- Nada de esta parte se ha probado en una máquina.

### Lectura para estadísticas
`energia::ultima_lectura_mc()` da la última temperatura que el núcleo ya leyó
(milésimas de grado e instante), sin leer el aparato; y se reexportan
`estadisticas_reposo`, `rendimiento_pedido` y `resumen_frecuencia`. Los usa
[estadisticas](estadisticas.md).

## Se toca libremente
- Mensajes del registro.
- Las constantes de tiempo del gobernador (periodo, holgura, margen,
  velocidad de bajada) y del historial de estados C.
- La lista de aparatos que despiertan de S3 (hoy botones y tapa).

## No tocar sin revisar
- `suspension.rs#ensamblador`: las rutinas dependen del primer campo de
  `ContextoCpu` (rbx, rbp, r12–r15, rsp en 0..48) y del contrato de entrada
  del trampolín (`rdi` = contexto, `rsi` = CR3, la pila no se usa antes de
  cargar la CR3). `reanudar_en_rust` no puede tocar GS, candados ni el
  registro antes de `cpu::reanudar_esta_cpu`.
- `suspension.rs#secuencia`: ver el motivo arriba; cada paso de la sección
  «Suspensión a RAM» tiene su lugar por una regla de ACPI o de la arquitectura.
- `reposo.rs#entrar`: perder la interrupción que despierta deja una CPU
  dormida hasta el próximo evento ajeno.

## Dónde tener más cuidado
- Requisitos sobre otras piezas: `reloj::suspender()` (solo anota; nada
  cambia), `reloj::reanudar() -> Result<(), Error>` (CPU de arranque,
  interrupciones apagadas: HPET, escala, TSC que no retrocede respecto de lo
  anotado, hora de pared del RTC, página de tiempo, temporizador del APIC) y
  `reloj::reanudar_cpu() -> Result<(), Error>` (cada secundaria: sincroniza
  su TSC con la de arranque, que mientras tanto llama a
  `atender_sincronizacion_tsc`, y rearma su temporizador del APIC). Ninguna
  de las tres puede pedir llamadas remotas. Si el TSC retrocede, las esperas
  vigiladas (`sinc::Vigilancia`) que cruzan la suspensión dan un bloqueo falso.
- `tareas::planificador::utilizacion(cpu)` se llama desde el temporizador
  del gobernador, en interrupción: tiene que ser una lectura sin candados
  durmientes.
- `ColaEspera::despertar_todos` se llama desde la SCI y desde la llamada
  remota de la suspensión (interrupciones apagadas).
- La SCI es de energía: `aparatos` no debe reclamar su GSI.
- `leer_smn` es el único acceso al par índice/dato SMN de 00:00.0; otra
  pieza que lo use sin pasar por aquí rompe la lectura de ambas.
- Una CPU en `ipi::llamar_en` esperando a la CPU de arranque mientras ésta
  coordina la suspensión se estaciona dentro de su espera; vuelve a esperar
  al despertar (su vigilancia depende del TSC continuo de arriba).
- `EVENTO_SUSPENDIENDO` (bit 5) y `PAQUETE_NOTIFICACION_ACPI` (8) están
  definidos en energía y no en `comun`; no hay llamada para registrar el
  puerto de notificaciones ni campo de impulso en `PoliticaFrecuencia`.
- Los participantes corren con el candado de la lista tomado.
- La IOMMU de Intel vuelve de S3 antes que los IOAPIC
  (`iommu::reponer_antes_de_ioapics`; si falla, pantalla de fallo) y se apaga
  antes de apagar o reiniciar (`iommu::apagar_para_salir`). La de AMD no se
  vuelve a encender tras S3, solo al restaurar una imagen de hibernación:
  queda como la deje el firmware.

- `fase` saca a cada CPU de la operación VMX de Intel
  (`virtualizacion::suspender_cpu`) antes de guardar su estado y la devuelve
  al despertar (`reanudar_cpu`); en AMD no hace nada.
- La suspensión a S3 corre dentro de `pila_sombra::sin_pila_sombra` (al
  despertar la CPU viene con S_CET en 0). Los MSR de CET (`U_CET`,
  `PL0_SSP`, `PL3_SSP`, `ISST_ADDR`) se guardan y reponen con los demás, solo
  si la parte de la pila sombra que los usa está elegida, y no cuentan como
  correcciones; `cpu::reanudar_esta_cpu` vuelve a escribir la ISST. Ver
  [pila-sombra](pila-sombra.md).

## Pruebas
Pendientes; ninguna escrita todavía. Lo que hay que verificar en la máquina
real, arrancando desde USB:
- Estados C: las cuentas de `estadisticas` crecen en C1, C2 y C3 con la
  máquina inactiva y el tiempo dentro se acerca al tiempo inactivo.
- Frecuencia: con carga, el pedido sube al más alto; con la CPU ociosa
  el temporizador deja de rearmarse; `fija` y `rendimiento` se reflejan en
  APERF/MPERF.
- Botón de encendido con y sin programa suscrito.
- S5 y reinicio desde una llamada.
- S3 con el botón y con la alarma del reloj: todas las CPU vuelven, el
  reloj sigue, las interrupciones de aparatos llegan y los programas reciben
  `REANUDADO`.
- Temperatura coherente con la de la placa.

## Lo que falta
Todo lo de [I-062](../investigacion/externa/I-062.md) está escrito el 2026-12-25, sin compilar ni probar.
- Estados P de K8: el TSC cambia de ritmo con ellos y el reloj sale del TSC. La frecuencia queda como la dejó el firmware, y se avisa.
- Silvermont y Airmont solo por `_PSS`; sin él, `control_frecuencia` es 0.
- Pedido de HWP para el paquete entero y ventana de actividad: cada CPU hace el suyo.
- C2 y C3 por los registros de la FADT cuando no hay `_CST`: queda C1.
- Una CPU en reposo hondo sigue recibiendo los vaciados de TLB de los demás.
- Un aviso de que cambió `_CST`: se registra y siguen los estados del arranque.
- Freno por los bits de `P_CNT` sin `_TSS`, ventiladores (`_ACx`) y dispositivos de `_PSL`: se frenan todas las CPU.
- Límites de potencia de los núcleos, los gráficos y la memoria, y todos los de los Atom de Silvermont y Airmont: `NoSoportado`.
- Clases de hilo de Thread Director: solo se usa lo que rinde cada núcleo.
