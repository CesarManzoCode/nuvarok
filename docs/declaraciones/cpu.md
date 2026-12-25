---
id: cpu
tipo: declaracion
capa: base
codigo: nucleo/src/cpu/
depende_de: [nucleo, comun, sinc, memoria, acpi, reloj, registro, fallos, tareas, llamadas, aparatos, errores, pila-sombra, seguridad, virtualizacion]
decisiones: [D-011, D-029, D-035, D-045]
errores: [E-008, E-281, E-292]
zonas_protegidas:
  - ruta: nucleo/src/cpu/entradas.rs#ensamblador-de-entradas
    huella: ""
    motivo: "Trozos por vector, entrada común, entrada paranoica y salida a usuario: un error en SWAPGS, en las pilas IST o en el formato del marco entrega el núcleo a un programa o lo cuelga sin dejar rastro."
  - ruta: nucleo/src/cpu/entradas_blindadas.rs
    huella: ""
    motivo: "Las mismas entradas con cambio de CR3, IBRS, IBPB y borrado del historial. Entre cargar la CR3 de usuario y salir solo se puede tocar lo expuesto; un acceso de más es un fallo triple. Los procesadores que las usan no son el de César: nadie las ha corrido."
  - ruta: nucleo/src/cpu/llamada_sistema.rs#entrada-syscall
    huella: ""
    motivo: "Entrada de syscall y vuelta por SYSRET: corre con la pila del usuario hasta cambiarla y SYSRET con RIP no canónica es una escalada de privilegios conocida."
  - ruta: nucleo/src/cpu/trampolin.rs#trampolin
    huella: ""
    motivo: "Código de modo real, protegido y largo copiado bajo 1 MiB y parchado; arranca las CPU secundarias y despierta de S3. Un byte mal y la CPU no arranca o se reinicia la máquina."
  - ruta: nucleo/src/cpu/percpu.rs#desplazamientos-datoscpu
    huella: ""
    motivo: "Los desplazamientos 0, 8, 16, 24 y 32 de DatosCpu, el TSS dentro de DatosCpu y la tabla TODAS los lee el ensamblador de las entradas."
  - ruta: nucleo/src/cpu/contexto.rs#cambiar
    huella: ""
    motivo: "Cambia rsp y la pila sombra del núcleo (RSTORSSP/SAVEPREVSSP); ContextoNucleo tiene rsp en 0 y ssp en 8, leídos por el ensamblador."
  - ruta: nucleo/src/cpu/contexto.rs#cambiar_primero
    huella: ""
    motivo: "Primer hilo de cada CPU: enciende S_CET y carga su pila sombra; ver la declaración pila-sombra."
---

# cpu

El procesador x86_64 tal como lo usa el núcleo: registros e instrucciones
privilegiadas, características y su activación, datos por CPU, GDT y TSS,
IDT y entradas en ensamblador, `syscall`, cambio de contexto, estado
vectorial, APIC local, IPI, copias seguras de memoria de usuario y arranque
de las demás CPU. El IOAPIC tiene su propia declaración (`ioapic`).
Investigación de base: [I-008](../investigacion/externa/I-008.md) (todo) e
[I-006](../investigacion/externa/I-006.md) (partes 2, 11 y 12). Los demás
procesadores de Intel, AMD, Hygon, Zhaoxin y VIA:
[I-061](../investigacion/externa/I-061.md).

## Qué hace y qué promete

Escrito en Rust estable sin dependencias ([D-029](../decisiones/D-029.md)),
con el ensamblador a mano porque la ABI `x86-interrupt` es inestable y no sabe
de SWAPGS. Se tomaron principios de Linux, FreeBSD, NT, XNU y Zircon, nunca
código ([D-045](../decisiones/D-045.md), [D-011](../decisiones/D-011.md)). Todo
fallo se lleva lo más lejos posible para mostrarlo completo
([D-035](../decisiones/D-035.md)): espera de IPI de más de 5 s, CPU que no
arranca (con la etapa del trampolín a la que llegó), errores del APIC,
interrupciones sin manejador, RIP no canónica al volver a usuario.

### Orden de arranque (en `cpu/mod.rs`)
0. `microcodigo::iniciar(info)`: antes de leer CPUID, que puede cambiar con él.
1. `iniciar_bsp_temprano() -> Result<(), Error>`: lo primero del núcleo, antes
   de la memoria. CPUID, requisitos (APIC, PAT, PGE, FXSR, SYSCALL, NX;
   si falta alguno, registra cuál y devuelve `NoSoportado`),
   `mitigaciones::decidir`, `DatosCpu`
   estático con pilas IST estáticas en `.bss`, GDT, segmentos, TSS, GS_BASE,
   TSC_AUX (si existe), IDT, CR0/CR4/EFER/PAT/XCR0, mitigaciones y SYSCALL. Deja las
   interrupciones apagadas.
2. `iniciar_bsp() -> Result<(), Error>`: con memoria y ACPI. PIC 8259
   reubicado a 0x20..0x2F y enmascarado, APIC local, y pilas IST con página de
   guarda en lugar de las estáticas.
3. `reloj` calibra el TSC y el temporizador del APIC.
4. `smp::arrancar_secundarias(trampolin_fisica) -> Result<ResumenSmp, Error>`.
5. `unsafe reanudar_esta_cpu(&'static DatosCpu) -> Result<(), Error>`: lo que
   hace cada CPU secundaria y cualquier CPU al volver de S3, microcódigo incluido.
6. `entradas_blindadas::aislar_ya()`: arma la tabla de usuario reducida, antes del
   primer espacio de usuario. Sin Meltdown no hace nada.

### `microcodigo`
Carga `UCODE-AMD.BIN` o `UCODE-INTEL.BIN` del paquete de arranque (el archivo del
fabricante, o varios seguidos) en cada CPU al encenderla y al volver de S3. Comprueba
firma, plataforma, largos y sumas; solo aplica una revisión más nueva. Si no hay
archivo sigue con la del BIOS. `microcodigo=no` lo apaga. `revision_actual()`,
`retener()` (conserva el archivo al liberar los datos del cargador).

### `identidad`
Microarquitectura, tipo de núcleo, cachés, TLB y topología de cada CPU, que cada una
anota de sí misma. `de(cpu)` da `InfoProcesador`; un programa la pide con
`ProcesadorInfo` (288). Es información: ninguna decisión depende del nombre.

### `erratas`
Por modelo: quita de `caracteristicas` lo que se anuncia y no funciona (`corregir`) y
escribe los arreglos por MSR (`aplicar_en_esta_cpu`), con el #GP reparado.

### `mitigaciones` y `entradas_blindadas`
- `decidir()` cruza la tabla de modelos, lo que declara el procesador y las opciones de
  arranque, y deja un `Plan` que el resto obedece. `informe()`: 20 ataques, cada uno
  no afecta, mitigado, en parte, VULNERABLE o apagado por opción, con su porqué. Sale
  en el registro y por `ProcesadorAtaques` (289).
- Se apagan todas con `mitigaciones=no` o una por una con `meltdown`, `spectre_v2`,
  `bhi`, `retbleed`, `srso`, `ssb`, `mds`, `taa`, `mmio`, `rfds`, `srbds`, `gds`, `tsa`,
  `zenbleed` o `div0` en `no`. `srso=ibpb` cierra SRSO con IBPB en cada entrada;
  `tsx=si` deja la memoria transaccional encendida.
- `entradas_blindadas` reemplaza la IDT, LSTAR y la salida a usuario solo si el plan
  pide algo que las normales no hacen: tablas separadas, IBRS o IBPB por entrada,
  borrado del historial, división propia o índice de CPU sin RDTSCP.
- En el Ryzen 5 5600G el plan es el de siempre (STIBP, IBPB, `verw` por TSA) con las
  entradas normales.

Lo de estas cuatro partes y lo demás de I-061 es del 2026-12-25: está escrito, sin
compilar ni probar.

### `registros`
MSR (`leer_msr` seguro, `escribir_msr` `unsafe`), CR0/2/3/4/8, XCR0, `cpuid`
(`Cpuid {eax, ebx, ecx, edx}`), TSC (`leer_tsc` ordenado con `lfence`,
`leer_tsc_sin_orden`, `leer_tscp` con TSC_AUX), puertos de 8/16/32 bits,
RFLAGS, `apagar_interrupciones() -> EstadoInterrupciones` /
`restaurar_interrupciones`, `sin_interrupciones`, `deshabilitar_interrupciones`,
`habilitar_interrupciones` (`unsafe`), `detener`, `habilitar_y_detener`,
`pausa`, `invlpg`, `invpcid`, `wbinvd`, `stac`/`clac`, `lfence`, `mfence`,
`rdrand64`/`rdseed64`. Constantes de MSR y de bits en `msr`, `efer`, `cr0`,
`cr4` (con `MCE`, que pone `errores` en cada CPU), `rflags`, `tipo_invpcid`.

### `caracteristicas`
- `detectar()` una sola vez; `caracteristicas()` / `intentar_caracteristicas()`;
  `tiene_rdrand()`, `tiene_rdseed()`, `tsc_invariante()`, `id_apic_por_cpuid()`,
  `requisitos_faltantes()`.
- Detecta x2APIC, NX, páginas de 1 GiB, PCID, INVPCID, SMEP, SMAP, UMIP,
  FSGSBASE, XSAVE/XSAVEOPT/XSAVEC/XSAVES, AVX/AVX2, PKU, TSC invariante y
  TSC-deadline, ARAT, RDRAND, RDSEED, RDTSCP, RDPID, MWAIT con sus subestados
  por estado C y MONITORX, CPPC (0x80000008 EBX 27), SVM (tablas anidadas,
  ASID), topología AMD (0x8000001E y 0x80000008), anchos de dirección,
  fabricante, marca, familia, modelo y paso, y bits de mitigación.
- `activar_en_esta_cpu()`: CR0 (WP, NE, MP; sin EM, TS, AM), EFER (SCE, NXE),
  PAT = `comun::arranque::pat::VALOR_MSR`, CR4 (PGE, OSFXSR, OSXMMEXCPT,
  OSXSAVE, FSGSBASE, SMEP, SMAP, UMIP, PKE, cada uno si existe; PCIDE si hay
  PCID, limpiando antes CR3[11:0]), XCR0, LFENCE serializante, erratas y mitigaciones. Con tablas
  separadas, sin PGE.
- `barrera_prediccion()` (IBPB, la llama `tareas` al cambiar de espacio) y
  `fijar_ssbd(bool)` (Speculative Store Bypass por hilo) obedecen el plan de
  `mitigaciones`. LFENCE serializante se fuerza por DE_CFG si CPUID no lo anuncia.

### `percpu`
- `MAX_CPUS = 256`. `DatosCpu` (`repr(C)`, alineado a 4096 porque las tablas separadas lo
  exponen): 0 = puntero a sí
  mismo, 8 = tope de la pila del núcleo del hilo actual, 16 = rsp de usuario de
  `syscall`, 24 = hilo actual (`AtomicPtr<()>`, opaco, de `tareas`), 32 =
  índice; después ID de APIC, UID ACPI, anidamiento de interrupciones,
  interrupciones atendidas, SPEC_CTRL, `en_linea`, `reprogramar_pendiente`,
  pilas IST y su GDT y TSS. Todo en ceros es válido (se reserva con
  `alloc_zeroed`).
- `DatosCpu::pila_ist(indice) -> u64`: tope de la pila IST `indice` (0 doble
  fallo, 1 NMI, 2 machine check, 3 depuración; 0 si no existe). Lo usa `fallos`
  para reconocer en qué pila está una cadena de llamadas.
- `actual()`, `indice()`, `cantidad()`, `de(i)`, `todas()` (iterador),
  `interrupciones_atendidas(i)`, `id_para_candado()`,
  `fijar_pila_nucleo(tope)` (gs:[8] y RSP0 del TSS; la llama `tareas` en cada
  cambio de hilo, con interrupciones apagadas).
- `PorCpu<T>(pub [T; MAX_CPUS])` con `actual()` y `de(i)`. Los elementos van
  seguidos: lo que cada CPU escribe a menudo va en `LineaPropia<T>` (alineado a
  64), para que las CPU no se quiten la línea de caché unas a otras.
- `registros::leer_base_fs()` y `escribir_base_fs(valor)`: `rdfsbase` y
  `wrfsbase` si la CPU los tiene; si no, el MSR.
- `MascaraCpus` (256 bits atómicos): `vacia`, `en_linea`, `solo`, `poner`,
  `quitar`, `quitar_si_estaba`, `contiene`, `esta_vacia`, `cantidad`,
  `vaciar`, `instantanea`, `iterar`.
- TSC_AUX de cada CPU (si existe) = su índice; `TODAS[índice]` = su `DatosCpu`.

### `gdt`
- Orden fijo: 0x00 nulo, 0x08 código núcleo 64, 0x10 datos núcleo, 0x18 datos
  usuario, 0x20 código usuario 64, 0x28 TSS (16 bytes), 0x38 datos cuyo límite es
  el índice de la CPU (se lee con LSL). STAR[63:48] = 0x10.
- TSS por CPU: IST1 doble fallo, IST2 NMI, IST3 machine check, IST4
  depuración (16 KiB con guarda; la CPU de arranque usa pilas estáticas hasta
  `iniciar_bsp`), mapa de puertos de 8 KiB y byte final 0xFF.
- `fijar_mapa_puertos(&[u8; 8192])` y `puertos_cerrados()`, que llama `tareas`
  al cambiar de proceso. Cerrar es barato: se pone la base del mapa fuera del
  límite del TSS (efecto igual a acortar el límite, sin recargar TR), y si ya
  estaba cerrado no hace nada.

### `idt` y `entradas`
- Una IDT de 256 puertas compartida. Trozos de 16 bytes por vector que
  empujan 0 si la CPU no pone código de error (con código: 8, 10, 11, 12, 13,
  14, 17, 21, 29, 30) y el número de vector.
- `MarcoInterrupcion` `repr(C)`: r15, r14, r13, r12, r11, r10, r9, r8, rbp,
  rdi, rsi, rdx, rcx, rbx, rax, vector, codigo_error, rip, cs, rflags, rsp, ss.
  `es_usuario()`, `es_llamada_sistema()`, `a_registros(fs, gs)`,
  `desde_registros(&RegistrosGenerales)`, `sanear_para_usuario()`,
  `rip_de_usuario()`.
- RFLAGS que elige un programa (`BANDERAS_USUARIO`): CF, PF, AF, ZF, SF, TF,
  DF, OF e ID. Siempre IF = 1 e IOPL = 0; nunca NT, RF, VM, AC, VIF ni VIP.
  Es una máscara, no un valor inicial: el valor inicial es
  `banderas_seguras(0)` (E-008).
- Despacho: 14 → `memoria::fallo::fallo_de_pagina`; NMI → `fallos::nmi`;
  18 → `fallos::machine_check`; demás excepciones → `fallos::excepcion`;
  0xE0 → `reloj::temporizadores::interrupcion`; 0xF0 solo marca
  `reprogramar_pendiente`; 0xF1 lo registra `memoria`; 0xF2 llamada remota;
  0xF3 parada; 0xF4 no hace nada (fuerza el paso por
  `tareas::al_volver_a_usuario`; si venía de usuario, además
  `fallos::memoria_danada`); 0xF5 (`VECTOR_ERRORES_PCIE`) →
  `aparatos::errores_pcie::interrupcion`; 0xF6 (`VECTOR_ERRORES_MCA`) →
  `errores::interrupcion`; 0xFE registra el error del APIC; 0xFF sin
  EOI; 0x30..0xDF manejadores registrados. EOI después del manejador.
- `reservar_vector() -> Result<u8>`, `liberar_vector(u8)`,
  `registrar(vector, fn(&mut MarcoInterrupcion, usize), dato) -> Result<()>`,
  `quitar(vector) -> Result<()>` (espera a que terminen las ejecuciones en
  curso), `interrupciones_atendidas(cpu)`. Todo esto también en
  `cpu::interrupciones`.
- Antes de volver a usuario desde cualquier entrada se llama a
  `tareas::al_volver_a_usuario(&mut MarcoInterrupcion)` y se sanea el marco.

### `llamada_sistema`
- STAR, LSTAR, CSTAR (misma entrada: no hay código de 32 bits), SFMASK = IF |
  TF | DF | AC | NT.
- La entrada arma el mismo `MarcoInterrupcion` (vector 0x100), habilita
  interrupciones, llama a `llamadas::despachar` y a
  `tareas::al_volver_a_usuario`, y vuelve por SYSRET solo con RIP de usuario,
  CS/SS de usuario, sin TF ni RF y con rcx = RIP y r11 = RFLAGS (SYSRET
  destruye rcx y r11: un marco reemplazado entero, como la entrada o salida
  del modo huésped o `AvisoVolver`, trae en ellos valores del programa); si
  no, por IRETQ.
- `unsafe entrar_usuario(&RegistrosGenerales) -> !`.

### `contexto`
`ContextoNucleo { rsp, ssp }`, `unsafe ContextoNucleo::nuevo(tope,
token_sombra: Option<u64>, entrada: extern "C" fn(usize) -> !, argumento)`
(el hilo empieza con interrupciones apagadas; con testigo, su pila sombra
nace preparada para volver a `inicio_hilo`), `unsafe extern "C" fn
cambiar(de, a)` (rbx, rbp, r12–r15, RFLAGS y, con la pila sombra del núcleo
encendida, la pila sombra) y `unsafe extern "C" fn cambiar_primero(a) -> !`
(abandona el contexto de arranque; enciende S_CET si la pila sombra del
núcleo está elegida). Ver [pila-sombra](pila-sombra.md).

### `fpu`
Ansioso con XSAVE: XCR0 = x87 | SSE | AVX, más AVX-512, APX y PKRU si existen, tamaño de
CPUID 0xD; `XSAVEOPT` si existe, si no `XSAVE`, y `FXSAVE` sin XSAVE.
`tamano_area()`, `xcr0()`, `area_inicial()` (FCW 0x37F, MXCSR 0x1F80),
`unsafe guardar(*mut u8)`, `unsafe restaurar(*const u8)`, `validar(&[u8])`
para estados que vienen de programas, y `AreaVectorial` (`nueva`, `guardar`,
`restaurar`, `reiniciar`, `bytes`, `cargar`), memoria del montón alineada a 64.

### `apic`
x2APIC por MSR si existe, si no xAPIC por MMIO sin caché. Un Intel que el firmware
dejó en xAPIC sigue ahí si alcanza a todas las CPU (`conviene_xapic`): x2APIC le pide
remapeo de interrupciones. Si el firmware atiende la LVT térmica por SMI, no se toca.
`programar_cmci(vector)` es de `errores`. `iniciar_local()`
(SVR 0xFF, LVT de error 0xFE, temporizador enmascarado con 0xE0, LINT0/LINT1
según las NMI locales de la MADT, TPR 0), `enmascarar_pic()`, `eoi()`,
`id_local()`, `en_servicio(v)`, `leer_y_limpiar_error()`, `describir_error()`,
`enviar_ipi`, `enviar_ipi_todas_excepto_yo`, `enviar_auto_ipi`, `enviar_nmi`,
`enviar_nmi_todas_excepto_yo`, `enviar_init`, `enviar_sipi`, y el temporizador
en bruto: `temporizador_una_vez(cuenta)`, `temporizador_detener()`,
`temporizador_cuenta_actual()`, `temporizador_divisor(1..=128)`.
LVT extendidas de AMD (registro 0x400, LVT `n` en 0x500 + 0x10·n):
`lvt_extendidas()` (0 sin CPUID 0x80000001 ECX bit 3), `leer_lvt_extendida(n)`
y `programar_lvt_extendida(n, vector)`, que se niega (`false`) si la LVT ya
está desenmascarada con otro vector; las usa `errores` en cada CPU.

`programar_lvt_termico(vector)` entrega los avisos térmicos de esta CPU en ese vector; `false` si el APIC no tiene esa entrada. La usa
[energia](energia.md).

### `ipi`
`llamar_en(&MascaraCpus, fn(usize), dato, esperar)` con casilla por CPU (sin
memoria dinámica; en la CPU actual se llama directo; mientras espera atiende
las peticiones que le llegan), `llamar_en_todas`,
`atender_llamadas_pendientes()` (atiende fuera de la IPI las peticiones
dirigidas a esta CPU; la usa el depurador mientras una CPU espera detenida con
interrupciones apagadas), `llamada_en_curso_aqui()`, `reprogramar(cpu)`,
`parar_las_demas()` (IPI 0xF3 y NMI de respaldo), `parada_solicitada()`,
`detener_esta_cpu()`. Pausa reanudable para el depurador del núcleo:
`pausar_las_demas() -> usize` (NMI a cada CPU en línea, espera 100 ms,
devuelve cuántas no llegaron), `reanudar_las_demas()`, `pausa_activa()`,
`tomar_pausa_pedida()` (la usa `fallos::nmi`), `marcar_en_pausa(bool)`,
`esta_en_pausa(cpu)`.

### `msr`
`leer(cpu, msr)` y `escribir(cpu, msr, valor)` para los MSR que pide un
programa, con el #GP reparado (`leer_aqui` y `escribir_aqui`, en esta CPU, para el
núcleo); `reparo(rip)` lo usa `fallos::excepcion`. Ver
[nucleo-ancla](nucleo-ancla.md).

`leer_aqui` y `escribir_aqui` hacen lo mismo en la CPU que ejecuta, desde cualquier contexto y sin esperar; un #GP se repara y da
`None` o `false`.

### `usuario`
`unsafe copiar_desde_usuario`, `unsafe copiar_a_usuario`, `leer_u32_usuario`,
`comparar_intercambiar_u32_usuario`, `poner_cero_usuario`,
`rango_de_usuario`, `buscar_recuperacion(rip)`. Rango comprobado en
`[USUARIO_INICIO, USUARIO_FIN)` sin desborde, STAC/CLAC, `lfence`, y entrada en
`.tabla_recuperacion` (pares relativos de 32 bits).

### `smp` y `trampolin`
- Se omiten las CPU repetidas en la MADT, los ID que significan «todas» y, sin x2APIC,
  los mayores de 0xFF (con aviso).
- `arrancar_secundarias`: de a una, INIT, 10 ms, SIPI, 200 µs, SIPI, hasta 1 s
  de espera; registra cada CPU que arrancó (y cuánto tardó) y cada una que no,
  con la etapa del trampolín a la que llegó; a la que falla se le envía INIT.
  Con cada una en línea atiende la medición de su TSC hasta que termina (1 s como
  mucho, con aviso) antes de seguir con la siguiente; al final llama a
  `reloj::declarar_tsc()`.
- El trampolín se copia a `InfoArranque.trampolin_fisica`, con una tabla de
  páginas temporal bajo 4 GiB (identidad de la página y mitad alta del
  núcleo). `instalar_trampolin(entrada_64, cr3, pila, datos_cpu)` sirve también
  para S3: `energia` instala su entrada y pone `pagina_trampolin()` como vector
  de despertar; la entrada recibe `rdi = datos_cpu`, `rsi = cr3`, carga la CR3
  final y después llama a `reanudar_esta_cpu`.

### `pila_sombra`
Pila sombra del procesador (CET) del núcleo y de usuario: detección por
CPUID, opción `pila_sombra`, CR4.CET, ISST por CPU, `PL0_SSP`/`PL3_SSP`,
`U_CET`, `sin_pila_sombra` y `cambiar_rip_de_marco`. Todo lo describe la
declaración [pila-sombra](pila-sombra.md) ([I-022](../investigacion/externa/I-022.md)). Además, en esta pieza:
- `caracteristicas` detecta CET_SS (`pila_sombra`) y pone CR4.CET si alguna
  parte está elegida; `registros::msr` tiene `U_CET`, `S_CET`, `PL0_SSP`,
  `PL3_SSP` e `ISST_ADDR`.
- `percpu`: `DatosCpu` tiene la tabla ISST (`TablaIsst`, `DESPL_ISST`) y el
  byte `pila_sombra_encendida` (`DESPL_PILA_SOMBRA`) que lee el ensamblador;
  `gs_listo()` dice si la CPU ya cargó su GS.
- `entradas`: la entrada paranoica de NMI baja la entrada 2 de la ISST en
  `MARGEN_SOMBRA_NMI` mientras atiende (igual que la pila IST2).
- `llamada_sistema`: `SETSSBSY` tras cargar la pila del núcleo y `CLRSSBSY`
  antes de `sysret`, solo si la pila sombra está encendida en la CPU;
  `entrar_usuario` libera y vuelve a tomar el testigo antes de saltar.
- `usuario`: `escribir_pila_sombra_usuario` (`WRUSS` con recuperación, como
  las demás copias de usuario).

## Se toca libremente
Los cuerpos en Rust de las funciones, los registros de diagnóstico y los
plazos de espera, mientras se cumplan los contratos de arriba y los de la
declaración `nucleo`.

## No tocar sin revisar
- **Ensamblador de entradas** (`entradas.rs`): decisión de SWAPGS por CS en la
  entrada común y por comparación de GS_BASE contra `TODAS[TSC_AUX]` en la
  paranoica; el paso de `#DB` de usuario a la pila del hilo y a su pila
  sombra (E-281); `lfence` tras la decisión; el ajuste de IST2 para NMI anidadas; el
  formato del marco y la salida con `verw`.
- **Entrada de `syscall`** (`llamada_sistema.rs`): se corre con la pila de
  usuario hasta cargar `gs:[8]`; la vuelta por SYSRET depende de las
  comprobaciones de `puede_volver_con_sysret`.
- **Trampolín** (`trampolin.rs`): modos real, protegido y largo; desplazamientos
  parchados; la CR3 temporal bajo 4 GiB.
- **Desplazamientos de `DatosCpu`** (`percpu.rs`): 0, 8, 16, 24, 32, el TSS
  dentro de `DatosCpu` y el arreglo `TODAS`; están comprobados en tiempo de
  compilación, pero cambiarlos exige revisar todo el ensamblador. Los de la
  pila sombra (`DESPL_PILA_SOMBRA`, `DESPL_ISST`) se calculan con
  `offset_of!` y el ensamblador los recibe como constantes.

## Dónde tener más cuidado
- El manejador de NMI (`fallos::nmi`) debe usar menos de 8 KiB de pila: si
  dentro de él ocurre una excepción, una segunda NMI usa la mitad de abajo de
  la pila IST2; una tercera cae en la página de guarda (doble fallo visible).
- En la entrada paranoica, si se interrumpió a un programa, `KERNEL_GS_BASE`
  tiene el GS del núcleo y no el del programa: lo que se atiende ahí no lee ni
  escribe las bases del hilo, no duerme y no cambia de hilo ni de marco. Lo que
  necesite algo de eso va por la entrada común; por eso `#DB` desde usuario pasa
  a ella (E-281).
- `detener_esta_cpu` y `parar_las_demas` sacan a su CPU de la operación VMX
  de Intel (`virtualizacion::apagar_cpu`) antes que nada: dentro de ella no
  atendería el INIT de un reinicio.
- `fallos::nmi` debe llamar a `ipi::detener_esta_cpu()` si
  `ipi::parada_solicitada()`.
- `tareas::al_volver_a_usuario` se llama con interrupciones apagadas y debe
  devolver con ellas apagadas, después de revisar otra vez lo pendiente.
- `tareas` fija la pila del núcleo con `percpu::fijar_pila_nucleo` antes de
  entrar a usuario y en cada cambio de hilo; guarda y restaura FS_BASE,
  KERNEL_GS_BASE y el estado vectorial del hilo.
- `memoria::fallo` debe leer CR2 antes de habilitar interrupciones y, ante un
  fallo en modo núcleo que no se pueda resolver, consultar
  `usuario::buscar_recuperacion(marco.rip)`.
- Las CPU secundarias no toman candados antes de cargar su GS.
- Las funciones de llamada remota corren con interrupciones apagadas y no
  hacen otra llamada remota.
- La memoria de una CPU que no arrancó no se libera (ya fue publicada).

- Con la pila sombra del núcleo encendida, nada puede cambiar el `rip` de un
  marco de interrupción del núcleo con una asignación directa: se usa
  `pila_sombra::cambiar_rip_de_marco`. Ni `call` sin `ret` (llenado del RSB),
  ni código ajeno (UEFI, un invitado, S3) corren sin `sin_pila_sombra`.
- CR4.CET exige CR0.WP; con CR4.CET puesto, CR0.WP ya no se puede quitar.

## Lo que falta
- Retpolines, retornos seguros (SRSO) y separar los saltos (ITS): el compilador no los
  hace. El informe los da por abiertos.
- AMX: no se enciende en XCR0; los programas ven que no está.
- Más de 256 CPU: las demás se avisan y no arrancan.
- Sin IBPB entre un huésped y el programa que lo maneja (VMSCAPE).
- Las tablas de modelos se contrastaron con lo publicado, no con las máquinas.
- SGX, TDX, LAM, LASS e interrupciones de usuario no se encienden: nada los usa.

## Pruebas
No hay pruebas automáticas ([D-038](../decisiones/D-038.md)). La prueba real es
el arranque en la máquina de César: el registro muestra la CPU detectada, sus
características y mitigaciones, el modo del APIC, cada CPU secundaria en línea
con su tiempo de arranque (o el motivo y la etapa si no arrancó), y el
programa `inicio` ejercita llamadas al sistema, excepciones de usuario, copias
de usuario con direcciones inválidas y llamadas remotas.

Las de la pila sombra están en la declaración [pila-sombra](pila-sombra.md)
y en la sección «seguridad» de `inicio`.

Fecha de esta declaración: 2026-12-20; actualizada el 2026-12-25 (demás procesadores) y el
2026-12-23 (`LineaPropia`,
base de FS y medición del TSC al arrancar cada CPU: está escrito, sin probar en la
máquina real).
