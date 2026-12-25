---
id: virtualizacion
tipo: declaracion
capa: base
codigo: nucleo/src/virtualizacion/
depende_de: [nucleo, comun, cpu, memoria, sinc, objetos, tareas, avisos, llamadas, registro, pila-sombra]
decisiones: [D-011, D-029, D-035, D-045]
errores: []
zonas_protegidas:
  - ruta: nucleo/src/virtualizacion/amd/svm.rs#entrada-salida-invitado
    huella: ""
    motivo: "Ensamblador de entrada y salida del invitado: el orden VMSAVE/VMLOAD, STI antes de VMRUN con GIF = 0, el guardado y borrado de los registros del invitado y el llenado del RSB. Un error deja el GS, los MSR o los registros del invitado en el núcleo, o predicciones sembradas por el invitado."
  - ruta: nucleo/src/virtualizacion/procesador.rs#ciclo_interno
    huella: ""
    motivo: "Secuencia que rodea a la entrada: publicación de la CPU antes de leer la generación anidada, `retener` (CLGI en AMD) antes de revisar expulsión y avisos, cambio y restauración de XCR0, y `soltar` (STGI) solo con el anfitrión completo. Un error pierde expulsiones, usa traducciones ya soltadas o corre el núcleo con estado del invitado."
  - ruta: nucleo/src/virtualizacion/amd/procesador.rs#entrar
    huella: ""
    motivo: "Cambio y restauración de TSC_AUX, SPEC_CTRL, DR6 y DR7 con GIF = 0 alrededor de VMRUN."
  - ruta: nucleo/src/virtualizacion/intel/vmx.rs#entrada-salida-invitado
    huella: ""
    motivo: "Ensamblador de entrada y salida de VT-x: RSP y RIP del anfitrión en el VMCS antes de cargar registros, VERW como último paso antes de VMLAUNCH o VMRESUME, guardado y borrado de los registros del invitado y llenado del RSB antes del primer `ret`. Un error congela la máquina o deja datos de uno en el otro."
  - ruta: nucleo/src/virtualizacion/intel/procesador.rs#entrar
    huella: ""
    motivo: "Orden de la entrada en VT-x: lo que cambió al VMCS, listas de MSR, DR6 y DR7, vaciado de la L1 de datos, entrada, DR6 y DR7, lectura de la salida y entrega de la NMI del anfitrión, todo con IF = 0."
  - ruta: nucleo/src/virtualizacion/intel/activacion.rs
    huella: ""
    motivo: "Operación VMX por CPU: FEATURE_CONTROL, bits fijos, VMXON, y VMCLEAR y VMXOFF antes de suspender, reiniciar o detener una CPU. Una CPU que queda en operación VMX no atiende INIT y la máquina no reinicia."
---

# virtualizacion

Máquinas virtuales para los programas con SVM (AMD-V) o VT-x (Intel): la base entra y sale
del invitado, le da memoria fijada de objetos de memoria por tablas
anidadas, inyecta los eventos que le piden y entrega como paquetes las
escrituras a trampas. Todo lo que es un aparato (APIC, temporizadores,
puertos, discos, CPUID, MSR) lo emula el programa que corre la máquina.
Investigación de base: [I-015](../investigacion/externa/I-015.md) (AMD) e
[I-060](../investigacion/externa/I-060.md) (Intel).

Lo general y lo de cada fabricante están separados por el rasgo `Respaldo`.
Los códigos de salida, los eventos, los atributos de segmento y el mapa de MSR
que ve el programa son los de SVM en los dos: en Intel el núcleo traduce, así
que el mismo programa corre en cualquiera. Lo de Intel está escrito contra la
especificación y no se ha probado en una máquina.

## Qué hace y qué promete

Escrito en Rust sin dependencias ([D-029](../decisiones/D-029.md)); se
tomaron principios de los hipervisores grandes, no código
([D-045](../decisiones/D-045.md), [D-011](../decisiones/D-011.md)). Solo
reparte procesador y memoria: no emula nada propio de un aparato. Lo que no
puede hacer lo dice en el registro y lo devuelve como error
([D-035](../decisiones/D-035.md)).

### Arranque
- `virtualizacion::iniciar_cpu()`: en cada CPU, después de `cpu` y `memoria`.
  Si CPUID anuncia VMX va por Intel (abajo); si no, por AMD. En AMD la primera detecta SVM y registra
  qué ofrece; si no hay SVM, si el firmware lo apagó (VM_CR.SVMDIS, con o
  sin bloqueo) o si faltan tablas anidadas o NRIP, lo registra con el motivo
  y todas las llamadas devuelven `NoSoportado`. En cada CPU comprueba su
  VM_CR, enciende EFER.SVME, pone VM_HSAVE_PA (una página por CPU, reusada
  al volver de suspensión) y reserva la VMCB del anfitrión; empieza una
  generación de ASID nueva con vaciado completo del TLB en la primera
  entrada.
- `virtualizacion::soporte() -> Result<Soporte, Error>` (`Soporte::Svm` o
  `Soporte::Vmx`, cada uno con lo que ofrece su procesador) y
  `virtualizacion::disponible() -> bool`.
- `suspender_cpu()` y `reanudar_cpu()` rodean la fase de suspensión de cada
  CPU ([energia](energia.md)); `apagar_cpu()` corre antes de detener una CPU,
  apagar, reiniciar o mostrar un fallo del núcleo ([cpu](cpu.md)). Las tres
  no hacen nada en AMD.
- En AMD, un mapa de puertos común en unos (16 KiB reservados, 12 usados): ningún
  invitado toca puertos físicos.

### `Maquina` (`TipoObjeto::MaquinaVirtual`)
- Se crea con `MaquinaCrear(recurso)`, que exige un recurso de
  `TipoRecurso::Virtualizacion`. Derechos por defecto: `DUPLICAR`,
  `TRANSFERIR`, `LEER`, `ESCRIBIR`, `ESPERAR`, `LEER_PROPIEDADES`,
  `ESCRIBIR_PROPIEDADES`.
- Tabla anidada propia. En AMD: 4 niveles, hojas de 4 KiB, 2^48 bytes de
  direcciones del invitado (la de Intel, abajo). Entradas con U/S; NX si el mapeo no da
  `EJECUTAR`; tipo de memoria por la PAT del anfitrión según la caché del
  objeto. Sus páginas se cargan al grupo del proceso creador; las
  intermedias viven hasta que la máquina se destruye.
- `MaquinaMapear(maquina, memoria, desplazamiento, direccion_invitado,
  largo, permisos)`: una ranura de `ObjetoMemoria` alineada a 4 KiB.
  `mapeo::LEER` obligatorio, más `ESCRIBIR`, `EJECUTAR` y `CONFIRMAR`
  (llena todo ya). Las páginas se fijan e instalan por trozos de 2 MiB del
  invitado al primer fallo; mientras están en la tabla están fijadas. Una
  ranura que se pisa con otra o con una trampa de MMIO da `YaExiste`. Hasta
  4096 ranuras.
- `MaquinaDesmapear(maquina, direccion_invitado, largo)`: quita ranuras
  enteras (`NoEncontrado` si no hay, `ArgumentoInvalido` si el rango corta
  una). Quita las hojas, sube la generación anidada, espera con una llamada
  remota a que salga del invitado toda CPU que corre uno de sus procesadores
  virtuales y recién entonces suelta las fijaciones.
- `MaquinaTrampa(maquina, tipo, direccion, largo, puerto, clave)`: tipos
  `trampa::MMIO` (alineado a 4 KiB, sin memoria mapeada) y
  `trampa::PUERTOS` (puertos). Las escrituras del invitado que el núcleo
  decodifica (MOV 88/89/C6/C7 a MMIO con decodificación asistida, alineadas a
  su tamaño; `OUT` simple a puertos) se encolan como paquete
  `paquete::TRAMPA_INVITADO` con `datos = [direccion, valor, tamaño |
  tipo << 8, id del procesador virtual]` y el invitado sigue; si el puerto
  está lleno o cerrado, la salida va al usuario. Con `puerto = 0` quita las
  trampas de ese tipo contenidas en el rango. Hasta 1024 trampas.

### `ProcesadorVirtual` (`TipoObjeto::ProcesadorVirtual`)
- `ProcesadorVirtualCrear(maquina, entrada)`: VMCB de 4 KiB, mapa de MSR de
  8 KiB y dos áreas vectoriales. Empieza en modo real con CS.base =
  `entrada & !0xFFFF` e IP = `entrada & 0xFFFF` (`entrada` < 2^32). Queda
  ligado al hilo que lo crea: solo ese hilo lo corre y lee o escribe su
  estado (`EstadoIncorrecto` desde otro). Hasta 256 por máquina. Derechos por
  defecto: `DUPLICAR`, `TRANSFERIR`, `LEER`, `ESCRIBIR`, `EJECUTAR`,
  `ESPERAR`, `LEER_PROPIEDADES`, `ESCRIBIR_PROPIEDADES`. `id_relacionado` es
  el de su máquina.
- `ProcesadorVirtualCorrer(procesador, *SalidaInvitado)`: corre hasta una
  salida que va al usuario (`Ok`, con `SalidaInvitado`); `Cancelado` si se
  lo expulsó; `Interrumpido` si el hilo tiene un aviso no enmascarado, se
  pidió su terminación o está suspendido. VMEXIT_INVALID vuelve con código
  `u64::MAX` y queda en el registro. Respeta la cuota de CPU del grupo y la
  reprogramación.
- Salidas que resuelve el núcleo sin volver al usuario: interrupción física,
  NMI, SMI, INIT, ventana de interrupción, IRET (bloqueo de NMI), #MC (se
  entrega al manejador del anfitrión con `int 18`), #DB y #AC no pedidos
  (se reinyectan), XSETBV (validado como la CPU: #UD, #GP(0) o XCR0 nuevo),
  fallo anidado que se llena con memoria de una ranura, y escrituras a
  trampas. Todo lo demás (CPUID, HLT, MSR, puertos, MMIO sin trampa,
  excepciones pedidas, apagado, instrucciones de SVM…) va al usuario.
- `ProcesadorVirtualLeerEstado` / `ProcesadorVirtualEscribirEstado
  (procesador, tipo, *buf, largo)`: tipos `estado::GENERAL`
  (`RegistrosInvitado`), `SISTEMA` (`SistemaInvitado`), `VECTORIAL` (área
  XSAVE estándar de `fpu::tamano_area()` bytes), `CONTROL`
  (`ControlInvitado`), `MSR` (8 KiB), `EVENTOS` (`EventosInvitado`) y
  `SALIDA` (`DetalleSalida`, solo lectura). El largo es exacto; al leer, uno
  menor da `BuferChico` con el tamaño en `rdx`. Lo escrito se valida: bits
  de RFLAGS y EFER que existen, CR0, DR6 y DR7 de 32 bits, DR7 sin puntos de
  parada, PAT con tipos válidos, XCR0 dentro del del núcleo, TSC_AUX de 32
  bits, SPEC_CTRL con bits que la CPU admite, CPL 0..=3, CR8 0..=15, eventos
  con formato de EVENTINJ. Escribir `SISTEMA` vacía el TLB del invitado.
- `ProcesadorVirtualInterrumpir(procesador, vector)`: 16..=255 marca una
  interrupción externa pendiente, `interrupcion::NMI` una NMI,
  `interrupcion::EXPULSAR` saca al procesador virtual (el `Correr` en curso o
  el próximo vuelve con `Cancelado`). Desde cualquier hilo; si el invitado
  corre en otra CPU, IPI `VECTOR_REVISAR`. `SENALADO` queda activo mientras
  haya interrupciones o NMI pendientes.
- Inyección: primero el evento por inyectar (el de EXITINTINFO o el que
  puso el usuario), después una NMI si no están bloqueadas ni hay sombra,
  después la mayor interrupción pendiente si IF = 1, sin sombra y con
  prioridad sobre CR8; si no se puede, ventana con V_IRQ y VINTR.
  Con `control::VENTANA` el programa pide la ventana para él: cuando el
  invitado puede recibir (IF = 1 y sin sombra, sin mirar el TPR) el `Correr`
  vuelve con el código `control::SALIDA_VENTANA` (VINTR). Es para quien lleva
  su propio controlador de interrupciones e inyecta por
  `EventosInvitado.inyectar` ([maquinas](maquinas.md)).
  Interrupciones por software, #BP y #OF interrumpidas no se reinyectan (el
  RIP sigue en la instrucción).
- Intercepciones forzadas: INTR, NMI, SMI, INIT, IOIO, MSR, apagado, INVD,
  cambio de tarea, FERR_FREEZE, RSM, INVLPGA, RDPMC, VMRUN, VMMCALL,
  VMLOAD, VMSAVE, STGI, CLGI, SKINIT, WBINVD, MONITOR, MWAIT, XSETBV, todo
  acceso a DR0–DR7, #DB, #AC y #MC. Configurables con `ControlInvitado`:
  excepciones (no 2, 9 ni 18), `control::*` (CPUID, HLT, RDTSC, RDTSCP,
  RDPMC, PAUSE, INVLPG, INTn, tablas, CR0 selectivo, ventana de
  interrupción), lecturas y escrituras
  de CR, desplazamiento del TSC. Mapa de MSR: pasan sin salir FS_BASE,
  GS_BASE, KERNEL_GS_BASE, STAR, LSTAR, CSTAR, SFMASK y SYSENTER_*,
  SPEC_CTRL (si existe), la escritura de PRED_CMD (si hay IBPB) y la lectura
  de TSC_AUX; el usuario solo puede sumar intercepciones.
- Mitigaciones: IBPB al cambiar de máquina en una CPU; SPEC_CTRL virtual o
  cambiado a mano; RSB llenado tras cada salida; registros del invitado
  borrados; DR6/DR7 del anfitrión restaurados; estado vectorial del hilo
  guardado y el del invitado cargado alrededor del ciclo, siempre con el
  XCR0 completo del núcleo.
- ASID por CPU con generaciones; un procesador virtual que cambia de CPU
  toma uno nuevo; si la generación anidada de la máquina cambió, vacía su
  ASID (o toma uno nuevo sin vaciado por ASID). Bits de limpieza de la VMCB
  siempre en cero.

### Intel VT-x
- **Exige** los MSR de controles «true», el detalle de INS y OUTS, EPT de 4
  niveles con caché normal, INVEPT, huésped sin restricciones, NMI virtuales,
  TPR virtual, mapa de MSR, salida por WBINVD y guardar y cargar PAT y EFER.
  Lo que falte se dice con el nombre o los bits y todo devuelve
  `NoSoportado`. También si el firmware trabó IA32_FEATURE_CONTROL sin VMX;
  si no lo trabó, el núcleo permite VMX y lo traba. Cada CPU compara lo suyo
  con lo de la primera; si difiere, no hay virtualización.
- **Operación VMX** por CPU desde el arranque (también la que arranca
  después). Un VMCS está activo en una CPU solo durante una tanda: VMPTRLD al
  empezar y VMCLEAR al terminar, así cualquier otra lo toma. Suspender
  escribe el VMCS actual y sale de VMX; reanudar vuelve y lo recarga.
- **EPT**: 4 niveles, o 5 si el procesador los tiene y pasa de 48 bits
  físicos; hojas de 4 KiB, de 2 MiB (512 páginas contiguas) y de 1 GiB (512
  hojas de 2 MiB iguales y contiguas); tipo de memoria según la caché del
  objeto; bits A/D si existen. Las hojas grandes ejecutables solo si el
  procesador declara que cambiar el tamaño de una página de código no da #MC.
  INVEPT al cambiar la generación anidada o la época de VMX de la CPU; VPID
  con INVVPID, y sin VPID vacía el procesador solo.
- **Estado**: el del invitado vive en el VMCS y en una copia del núcleo; los
  MSR que el VMCS no tiene (KERNEL_GS_BASE, STAR, LSTAR, CSTAR, SFMASK,
  TSC_AUX, SPEC_CTRL) cambian con las listas de carga y guardado. DR6 y DR7
  se guardan alrededor de la entrada. CET queda apagada en el invitado y en
  la salida (`sin_pila_sombra`).
- **Escrituras de CR0 y CR4** que tocan bits guardados: las emula el núcleo
  con la validación del procesador, la carga de los PDPTE y el paso a modo
  largo. El invitado ve CR0.NE, CR4.VMXE y CR4.MCE como los escribió.
- **Escrituras a trampas de MMIO**: VT-x no da los bytes de la instrucción;
  el núcleo los lee por las tablas del invitado, fuera del ciclo.
- **CPUID sin interceptar** sale siempre: el núcleo la contesta sin VMX, SMX,
  SGX, CET, XSAVES ni lo demás que el invitado no puede usar.
- **Entrada rechazada**: se muestra el error de instrucción o el motivo con
  su calificación y el VMCS entero (hasta 4 veces por procesador virtual) y
  sale con `u64::MAX`. Una mala configuración de EPT muestra las entradas de
  la raíz a la hoja y sale como NPF con el bit de reservados.
- **Mitigaciones**, decididas por CPU con ARCH_CAPABILITIES: vaciado de la L1
  de datos (L1TF) y VERW (MDS, TAA, MMIO, RFDS) antes de entrar; RSB llenado
  con LFENCE al salir; IBPB al cambiar de máquina.

### Módulos
- `activacion`: fabricante y habilitación por CPU.
- `respaldo`: rasgo `Respaldo`, `Comun`, `Cola`, `Motivo`, mapa de MSR.
- `formatos`: códigos y formatos de la interfaz (los de SVM).
- `tabla`: `TablaAnidada` (NPT o EPT).
- `numeracion`: ASID y VPID por CPU, cambio de máquina.
- `anfitrion`: DR6/DR7, #MC, NMI e interrupciones del anfitrión.
- `maquina`: `Maquina`.
- `procesador`: `ProcesadorVirtual` y el ciclo.
- `decodificar`: escrituras `MOV` a MMIO.
- `amd/`: `svm` (VMCB, instrucciones, ensamblador), `activacion`, `npt` y
  `procesador` (`RespaldoSvm`).
- `intel/`: `vmx` (MSR, campos, instrucciones, ensamblador), `activacion`,
  `ept`, `estado`, `procesador` (`RespaldoVmx`), `salidas` (traducción),
  `recorrido` (lectura de la instrucción) y `volcado`.
- `interfaz`: reexporta `comun::llamadas::virtualizacion` (tipos de trampa y de estado, valores
  de interrupción, `control::*`, `RegistrosInvitado`, `SegmentoInvitado`,
  `SistemaInvitado`, `ControlInvitado`, `EventosInvitado`, `DetalleSalida`)
  y las marca como `Plano`.
- Manejadores en `nucleo/src/llamadas/virtualizacion.rs`.

## Lo que falta
- **Probar en una máquina con Intel**: nada de `intel/` ha corrido.
- **APICv** (registros del APIC y entrega virtual): se detecta y se informa,
  no se usa. El controlador de interrupciones lo lleva el programa y la
  interfaz no tiene cómo entregarle el suyo al procesador; las interrupciones
  van por inyección y ventana.
- **Temporizador de expropiación**: se detecta y no se arma; al invitado lo
  sacan las interrupciones del anfitrión. Si saliera, se vuelve a entrar.
- **Intercepciones que VT-x no tiene**: lecturas de CR0, CR2 y CR4,
  escrituras de CR2, `INT n`, y lecturas o escrituras de las tablas de
  descriptores por separado. Pedirlas da `NoSoportado`.
- **Escrituras de CR0 o CR4 pedidas** que no cambian ningún bit no salen.
- **Caché apagada por el invitado** (CR0.CD): la ve puesta, pero su memoria
  sigue con caché.
- **INVPCID** interceptada junto con INVLPG: se cumple vaciando todo el VPID,
  sin validar el descriptor en memoria.
- **L1TF sin la orden de vaciar la L1**: se avisa y se corre igual.
- **Historial de saltos (BHI) y Spectre v2 del núcleo en Intel**: la salida
  no limpia el historial ni pone IBRS; el núcleo solo configura las
  mitigaciones que anuncia AMD.

## Se toca libremente
- Mensajes del registro, límites (`MAX_MAPEOS`, `MAX_TRAMPAS`,
  `MAX_PROCESADORES`) y el tamaño de trozo de fijación.
- El decodificador de escrituras (`decodificar.rs`), siempre que ante la
  duda devuelva `None`.
- Qué intercepciones configurables existen, mientras las forzadas sigan
  forzadas.

## No tocar sin revisar
- **Entrada y salida del invitado en AMD** (`amd/svm.rs`, `global_asm!` de
  `nuvarok_svm_correr`): VMSAVE del anfitrión y VMLOAD del invitado antes de
  cargar registros; STI justo antes de VMRUN (con GIF = 0 todavía); al salir,
  guardar los registros del invitado, borrarlos, VMSAVE del invitado,
  VMLOAD del anfitrión, CLI y llenar el RSB antes del primer `ret`. Entre
  VMLOAD del invitado y VMLOAD del anfitrión el GS es del invitado.
- **Entrada y salida del invitado en Intel** (`intel/vmx.rs`, `global_asm!`
  de `nuvarok_vmx_correr`, y `entrar` de `intel/procesador.rs`): sin GIF, todo
  corre con IF = 0; lo que llegue antes de entrar saca al invitado apenas
  entra. Tras VERW solo se toca la pila propia. TR y los límites de GDTR e
  IDTR se reponen en `terminar`, porque la salida los cambia.
- **Ciclo interno** (`procesador.rs`, `ciclo_interno`, y `entrar` de
  `amd/procesador.rs`): la CPU se publica en
  `Maquina::en_invitado` y en `cpu_en_invitado` con orden total antes de
  leer la generación anidada y antes de CLGI; expulsión, avisos, terminación,
  suspensión y reprogramación se revisan con GIF = 0; XCR0, TSC_AUX,
  SPEC_CTRL y DR6/DR7 se cambian y restauran con GIF = 0; STGI solo con el
  anfitrión completo; nada duerme entre `apagar_interrupciones` y
  `restaurar_interrupciones`.

## Dónde tener más cuidado
- `Maquina::desmapear` y los caminos de error de `llenar_trozo` sueltan
  páginas solo después de `vaciar_invitados`; nunca con candados tomados.
- Orden de candados: el cerrojo de memoria de la máquina (durmiente) por
  fuera del candado de trampas (giratorio de lectura); fijar memoria y la
  llamada remota, sin ninguno tomado.
- `atender_salida` corre con IF = 0: lo que lee memoria del invitado o toma
  el cerrojo de la máquina se deja en `Pendiente` y se hace en `completar`.
- Dentro del ciclo interno solo se usan candados giratorios (trampas y
  puertos): los manejadores de interrupción corren con el estado vectorial
  del invitado cargado, que el núcleo no usa.
- Una #MC que llegue con GIF = 0 vería el TSC_AUX y el GS del invitado (ver
  I-015, por investigar).
- En AMD la ventana de NMI no existe sin NMI virtual: una NMI pendiente con el
  invitado en sombra espera la próxima salida (a lo sumo el próximo tic del
  anfitrión).
- `ProcesadorVirtual` es `Sync` porque su estado solo lo toca el hilo dueño
  con `en_uso` tomado; cualquier acceso nuevo al estado pasa por `tomar`.

- `nuvarok_svm_correr` y `nuvarok_vmx_correr` (con el llenado del RSB)
  corren dentro de `pila_sombra::sin_pila_sombra` ([pila-sombra](pila-sombra.md)).

## Pruebas
No hay pruebas automáticas ([D-038](../decisiones/D-038.md)). La prueba real
es el arranque en la máquina de César: el registro dice si SVM o VT-x está y qué
ofrece (o por qué no), y un programa de usuario crea una máquina, mapea
memoria, corre un invitado en modo real que escribe a una trampa de puertos,
ejecuta CPUID y HLT, y recibe interrupciones y expulsiones desde otro hilo.

Fecha de esta declaración: 2026-12-25.
