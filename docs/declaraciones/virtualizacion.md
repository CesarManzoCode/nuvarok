---
id: virtualizacion
tipo: declaracion
capa: base
codigo: nucleo/src/virtualizacion/
depende_de: [nucleo, comun, cpu, memoria, sinc, objetos, tareas, avisos, llamadas, registro, pila-sombra]
decisiones: [D-011, D-029, D-035, D-045]
errores: []
zonas_protegidas:
  - ruta: nucleo/src/virtualizacion/svm.rs#entrada-salida-invitado
    huella: ""
    motivo: "Ensamblador de entrada y salida del invitado: el orden VMSAVE/VMLOAD, STI antes de VMRUN con GIF = 0, el guardado y borrado de los registros del invitado y el llenado del RSB. Un error deja el GS, los MSR o los registros del invitado en el núcleo, o predicciones sembradas por el invitado."
  - ruta: nucleo/src/virtualizacion/procesador.rs#ciclo_interno
    huella: ""
    motivo: "Secuencia que rodea a VMRUN: publicación de la CPU antes de leer la generación anidada, CLGI antes de revisar expulsión y avisos, cambio y restauración de XCR0, TSC_AUX, SPEC_CTRL, DR6 y DR7 con GIF = 0, y STGI solo con el anfitrión completo. Un error pierde expulsiones, usa traducciones ya soltadas o corre el núcleo con estado del invitado."
---

# virtualizacion

Máquinas virtuales para los programas con SVM (AMD-V): la base entra y sale
del invitado, le da memoria fijada de objetos de memoria por tablas
anidadas, inyecta los eventos que le piden y entrega como paquetes las
escrituras a trampas. Todo lo que es un aparato (APIC, temporizadores,
puertos, discos, CPUID, MSR) lo emula el programa que corre la máquina.
Investigación de base: [I-015](../investigacion/externa/I-015.md).

## Qué hace y qué promete

Escrito en Rust sin dependencias ([D-029](../decisiones/D-029.md)); se
tomaron principios de los hipervisores grandes, no código
([D-045](../decisiones/D-045.md), [D-011](../decisiones/D-011.md)). Solo
reparte procesador y memoria: no emula nada propio de un aparato. Lo que no
puede hacer lo dice en el registro y lo devuelve como error
([D-035](../decisiones/D-035.md)).

### Arranque
- `virtualizacion::iniciar_cpu()`: en cada CPU, después de `cpu` y `memoria`,
  y otra vez al volver de una suspensión. La primera detecta SVM y registra
  qué ofrece; si no hay SVM, si el firmware lo apagó (VM_CR.SVMDIS, con o
  sin bloqueo) o si faltan tablas anidadas o NRIP, lo registra con el motivo
  y todas las llamadas devuelven `NoSoportado`. En cada CPU comprueba su
  VM_CR, enciende EFER.SVME, pone VM_HSAVE_PA (una página por CPU, reusada
  al volver de suspensión) y reserva la VMCB del anfitrión; empieza una
  generación de ASID nueva con vaciado completo del TLB en la primera
  entrada.
- `virtualizacion::soporte() -> Result<&'static Soporte, Error>` y
  `virtualizacion::disponible() -> bool`. `Soporte { revision, asids,
  vaciado_por_asid, decodificacion_asistida, limpieza_vmcb,
  spec_ctrl_virtual, avic, vgif, filtro_pausa, nmi_virtual, spec_ctrl,
  bits_spec_ctrl }`.
- Un mapa de puertos común en unos (16 KiB reservados, 12 usados): ningún
  invitado toca puertos físicos.

### `Maquina` (`TipoObjeto::MaquinaVirtual`)
- Se crea con `MaquinaCrear(recurso)`, que exige un recurso de
  `TipoRecurso::Virtualizacion`. Derechos por defecto: `DUPLICAR`,
  `TRANSFERIR`, `LEER`, `ESCRIBIR`, `ESPERAR`, `LEER_PROPIEDADES`,
  `ESCRIBIR_PROPIEDADES`.
- Tabla anidada propia de 4 niveles, hojas de 4 KiB, 2^48 bytes de
  direcciones del invitado. Entradas con U/S; NX si el mapeo no da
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

### Módulos
- `svm`: MSR, CPUID, disposición de la VMCB, códigos, `Vmcb`, `clgi`,
  `stgi`, DR6/DR7, `correr` (ensamblador).
- `activacion`: detección, habilitación por CPU, ASID, IBPB entre máquinas,
  mapa de puertos.
- `npt`: `TablaAnidada`.
- `maquina`: `Maquina`.
- `procesador`: `ProcesadorVirtual`.
- `decodificar`: escrituras `MOV` a MMIO.
- `interfaz`: reexporta `comun::llamadas::virtualizacion` (tipos de trampa y de estado, valores
  de interrupción, `control::*`, `RegistrosInvitado`, `SegmentoInvitado`,
  `SistemaInvitado`, `ControlInvitado`, `EventosInvitado`, `DetalleSalida`)
  y las marca como `Plano`.
- Manejadores en `nucleo/src/llamadas/virtualizacion.rs`.

## Se toca libremente
- Mensajes del registro, límites (`MAX_MAPEOS`, `MAX_TRAMPAS`,
  `MAX_PROCESADORES`) y el tamaño de trozo de fijación.
- El decodificador de escrituras (`decodificar.rs`), siempre que ante la
  duda devuelva `None`.
- Qué intercepciones configurables existen, mientras las forzadas sigan
  forzadas.

## No tocar sin revisar
- **Entrada y salida del invitado** (`svm.rs`, `global_asm!` de
  `nuvarok_svm_correr`): VMSAVE del anfitrión y VMLOAD del invitado antes de
  cargar registros; STI justo antes de VMRUN (con GIF = 0 todavía); al salir,
  guardar los registros del invitado, borrarlos, VMSAVE del invitado,
  VMLOAD del anfitrión, CLI y llenar el RSB antes del primer `ret`. Entre
  VMLOAD del invitado y VMLOAD del anfitrión el GS es del invitado.
- **Ciclo interno** (`procesador.rs`, `ciclo_interno`): la CPU se publica en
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
- Dentro del ciclo interno solo se usan candados giratorios (trampas y
  puertos): los manejadores de interrupción corren con el estado vectorial
  del invitado cargado, que el núcleo no usa.
- Una #MC que llegue con GIF = 0 vería el TSC_AUX y el GS del invitado (ver
  I-015, por investigar).
- La ventana de NMI no existe sin NMI virtual: una NMI pendiente con el
  invitado en sombra espera la próxima salida (a lo sumo el próximo tic del
  anfitrión).
- `ProcesadorVirtual` es `Sync` porque su estado solo lo toca el hilo dueño
  con `en_uso` tomado; cualquier acceso nuevo al estado pasa por `tomar`.

- `nuvarok_svm_correr` (con `VMRUN` y el llenado del RSB) corre dentro de
  `pila_sombra::sin_pila_sombra` ([pila-sombra](pila-sombra.md)).

## Pruebas
No hay pruebas automáticas ([D-038](../decisiones/D-038.md)). La prueba real
es el arranque en la máquina de César: el registro dice si SVM está y qué
ofrece (o por qué no), y un programa de usuario crea una máquina, mapea
memoria, corre un invitado en modo real que escribe a una trampa de puertos,
ejecuta CPUID y HLT, y recibe interrupciones y expulsiones desde otro hilo.

Fecha de esta declaración: 2026-12-21.
