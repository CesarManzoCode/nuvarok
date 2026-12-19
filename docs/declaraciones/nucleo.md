---
id: nucleo
tipo: declaracion
capa: base
codigo: nucleo/
depende_de: [comun, arranque]
decisiones: [D-011, D-012, D-016, D-021, D-029, D-030, D-031, D-035, D-045, D-049]
errores: []
zonas_protegidas:
  - ruta: comun/src/llamadas.rs
    huella: ""
    motivo: "Interfaz estable con los programas: cualquier cambio rompe a todos los programas y a la biblioteca."
  - ruta: comun/src/arranque.rs
    huella: ""
    motivo: "Contrato entre el cargador y el núcleo: los dos lados tienen que cambiar juntos."
  - ruta: nucleo/enlace.ld
    huella: ""
    motivo: "El cargador depende de los segmentos y de los símbolos que define."
---

# nucleo

Declaración general del núcleo de Nuvarok: arquitectura, reglas del código y
contratos entre sus piezas. Cada pieza tiene además su propia declaración.

## Qué hace y qué promete

El núcleo solo reparte los turnos del procesador, la memoria y los aparatos
([D-029](../decisiones/D-029.md)); todo lo demás lo construyen piezas de modo
usuario ([D-030](../decisiones/D-030.md)). Nada propio de Linux entra aquí
([D-031](../decisiones/D-031.md)): la personalidad Linux se arma con los
mecanismos generales, sobre todo con el modo huésped (llamadas de programas
ajenos atrapadas y devueltas a la personalidad), los objetos de memoria con
copia al escribir y los avisos asíncronos.

Lista completa de lo que hace, sacada de [I-006](../investigacion/externa/I-006.md);
el estado de cada parte está en `estado-actual.md`.

### Forma general

- **Arranque:** un cargador UEFI propio (`arranque`, declaración `arranque`)
  carga el núcleo ELF y los programas del paquete de arranque, arma tablas de
  páginas con mapa directo y núcleo en posiciones aleatorias, y salta al núcleo.
- **Objetos y manijas:** todo recurso del núcleo es un objeto con señales; los
  programas lo nombran con manijas con derechos (principio de Zircon, NT y seL4).
- **Núcleo no expropiable:** el código del núcleo corre con interrupciones
  habilitadas pero nunca se le quita el procesador en medio: el cambio de hilo
  ocurre al bloquear, al volver a modo usuario o en puntos de preferencia
  explícitos dentro de operaciones largas. Elimina una clase entera de
  condiciones de carrera sin costo de latencia, porque ninguna llamada corre
  mucho tiempo sin un punto de preferencia.
- **Por CPU:** cada CPU tiene su `DatosCpu`, al que apunta GS en modo núcleo.
- **Seguridad del hardware:** NX, SMEP, SMAP, UMIP, WP y W^X en todo el núcleo.
  Mitigaciones de Zen 3 según [I-008](../investigacion/externa/I-008.md).

### Módulos del núcleo (`nucleo/src/`)

| Módulo | Pieza | Qué contiene |
|---|---|---|
| `main.rs` | — | `entrada_nucleo`, orden de arranque |
| `sinc/` | `sinc` | `Candado<T>`, `Una<T>`, `Cerrojo<T>`, `Rcu` |
| `registro.rs` | `registro` | registro del núcleo en memoria, persistente entre arranques; macros `info!`, `aviso!`, `error!`, `depurar!` |
| `consola/` | `consola` | texto sobre el framebuffer y puerto serie |
| `cpu/` | `cpu` | registros, GDT/TSS, IDT, entradas en ensamblador, excepciones, llamadas, cambio de contexto, FPU, por CPU, SMP, APIC, IOAPIC, vectores |
| `reloj/` | `reloj` | TSC, HPET, RTC, reloj monotónico y de pared, temporizadores por CPU, página de tiempo |
| `acpi/` | `acpi` | tablas e intérprete AML |
| `memoria/` | `memoria` | memoria física, tablas de páginas, montón, zona del núcleo, objetos de memoria, espacios, fallos de página, TLB, paginadores, presión |
| `tareas/` | `tareas` | procesos, hilos, planificador, esperas, futex, grupos |
| `objetos/` | `objetos` | objeto, señales, manijas, canal, puerto, evento, temporizador, excepciones |
| `llamadas/` | `llamadas` | tabla de llamadas, copia segura usuario↔núcleo |
| `avisos/` | `avisos` | avisos asíncronos y modo huésped |
| `aparatos/` | `aparatos` | PCI, MSI/MSI-X, interrupciones a usuario, DMA |
| `iommu/` | `iommu` | IOMMU AMD (AMD-Vi) |
| `energia/` | `energia` | reposo de CPU, frecuencia, suspensión, apagado, reinicio |
| `medicion/` | `medicion` | contadores, latencias, barra en pantalla, PMU, trazas |
| `fallos/` | `fallos` | pantalla de fallos, cadena de llamadas, símbolos, vigilancia |
| `programas/` | `programas` | carga del primer programa y paquete de arranque |
| `azar.rs` | `azar` | generador aleatorio criptográfico |
| `virtualizacion/` | `virtualizacion` | AMD-V con tablas anidadas |

## Reglas del código

- Rust estable 1.98, edición 2024, `#![no_std]`. Ninguna dependencia externa:
  todo se escribe aquí ([D-029](../decisiones/D-029.md), [D-011](../decisiones/D-011.md)).
- Identificadores en español sin acentos ni ñ (`monton`, `nucleo`, `senal`),
  comentarios en español. Las siglas del hardware se conservan (APIC, MSR, TSC, PCI).
- Cada bloque `unsafe` es tan chico como se pueda y lleva encima un comentario
  `// SEGURIDAD:` con la razón exacta por la que es correcto. `unsafe fn` dice
  en su documentación `# Seguridad` lo que debe cumplir quien la llama.
- Sin código provisional, sin "por hacer", sin `todo!()`, sin `unimplemented!()`.
- Todo error que pueda provocar un programa o el hardware se devuelve como
  `Result<_, Error>` (`comun::llamadas::Error`). El pánico (`panic!`, `assert!`)
  queda solo para invariantes rotas del propio núcleo, y siempre lleva un
  mensaje que diga qué invariante falló.
- Nunca se desreferencia un puntero de usuario: se usa `llamadas::usuario`.
- Candados: `Candado<T>` (giratorio, apaga interrupciones) para secciones
  cortas; nunca se duerme con uno tomado. `Cerrojo<T>` (durmiente) para
  secciones largas. El orden de los candados está escrito en la declaración de
  cada pieza que tome más de uno.
- Operaciones largas (recorrer o destruir espacios grandes, poner a cero mucha
  memoria) llaman a `tareas::planificador::punto_de_preferencia()`.
- La aritmética que puede desbordar con datos de usuario usa `checked_*`; el
  perfil de compilación tiene las comprobaciones de desborde encendidas.
- Nombres y estructura que se entiendan sin explicación.

## Contratos entre piezas

Lo que una pieza ofrece a las demás. Los nombres son exactos.

### `sinc`
- `Candado<T>`: `new(T)`, `lock() -> GuardaCandado<T>` (apaga interrupciones y
  las restaura al soltar), `try_lock()`, `forzar_desbloqueo()` (solo pánico).
  Candado de tickets. Detecta esperas de más de 5 s y llama a `fallos::bloqueo_candado`.
- `Una<T>`: inicialización única: `new()`, `iniciar(T)`, `obtener() -> &T`,
  `intentar_obtener() -> Option<&T>`.
- `Cerrojo<T>`: exclusión mutua durmiente, con herencia de prioridad.
- `Rcu`: lectura sin candado; `rcu::leer(|| ...)`, `rcu::sincronizar()`,
  `rcu::diferir(Box<dyn FnOnce()>)`. Un periodo de gracia termina cuando cada
  CPU pasó por un estado quieto (vuelta a usuario, inactividad o cambio de hilo).

### `cpu`
- `registros`: `leer_msr(u32) -> u64`, `escribir_msr(u32, u64)`, `cpuid(hoja, subhoja) -> Cpuid`,
  `leer_cr0/2/3/4`, `escribir_cr0/3/4`, `leer_tsc()`, `entrada_puerto_8/16/32`, `salida_puerto_8/16/32`,
  `interrupciones_habilitadas()`, `sin_interrupciones(|| ..)`, `detener()` (hlt), `pausa()`.
- `percpu`: `struct DatosCpu` (desplazamientos fijos usados por el ensamblador:
  `0` = puntero a sí mismo, `8` = pila del núcleo para `syscall`, `16` = rsp de
  usuario guardado, `24` = hilo actual), `actual() -> &'static DatosCpu`,
  `indice() -> usize`, `cantidad() -> usize`, `todas() -> &[&DatosCpu]`.
- `interrupciones`: `MarcoInterrupcion` (registros guardados por la entrada),
  `registrar(vector, fn(&mut MarcoInterrupcion))`, `reservar_vector() -> Result<u8>`,
  `liberar_vector(u8)`; vectores fijos: `0x20..0x2f` libres (PIC enmascarado),
  `0x30..0xdf` aparatos, `0xe0` temporizador APIC, `0xf0` reprogramar,
  `0xf1` vaciar TLB, `0xf2` llamada remota, `0xf3` parada, `0xfe` error APIC, `0xff` espurio.
- `apic`: `iniciar_local()`, `eoi()`, `id_local() -> u32`, `enviar_ipi(destino: u32, vector: u8)`,
  `enviar_ipi_todas_excepto_yo(vector)`, `enviar_nmi(destino)`, `enviar_init(destino)`, `enviar_sipi(destino, pagina)`,
  `temporizador_una_vez(ns)`, `temporizador_detener()`.
- `ioapic`: `enrutar(gsi, vector, apic_destino, Disparo, Polaridad)`, `enmascarar(gsi)`, `desenmascarar(gsi)`.
- `contexto`: `ContextoNucleo` (rsp guardado), `unsafe fn cambiar(de: *mut ContextoNucleo, a: *const ContextoNucleo)`.
- `fpu`: `AreaVectorial` (XSAVE alineada a 64, tamaño de CPUID 0xD), `guardar(&mut)`, `restaurar(&)`, `inicial()`.
- `smp`: `arrancar_secundarias(rutina_por_cpu)`.
- Entrada a modo usuario: `unsafe fn entrar_usuario(&RegistrosGenerales) -> !`.
- Gancho de llamadas: el ensamblador de `syscall` guarda un `MarcoLlamada` y llama a
  `llamadas::despachar(&mut MarcoLlamada)`; al volver revisa avisos pendientes y
  reprogramación (`tareas::al_volver_a_usuario`).

### `reloj`
- `monotonico() -> Instante` (ns desde el arranque), `pared() -> i64` (ns desde 1970),
  `tsc_a_ns(u64)`, `ns_a_tsc(u64)`, `frecuencia_tsc() -> u64`.
- `temporizadores`: `Temporizador::new(fn(&Temporizador, dato), dato)`,
  `armar(plazo, holgura)`, `cancelar() -> bool`. Cola por CPU; el APIC se programa
  para el plazo más cercano (sin tic periódico).
- `pagina_tiempo`: marco físico de la `PaginaTiempo` que se mapea de solo lectura en cada proceso.

### `memoria`
- Tipos: `DirFisica(u64)`, `DirVirtual(u64)`, `NumeroMarco(u64)`.
- `fisica_a_virtual(DirFisica) -> *mut u8` (mapa directo).
- `fisica`: `reservar(orden, Zona) -> Result<DirFisica>`, `liberar(DirFisica, orden)`,
  `reservar_pagina() -> Result<DirFisica>` (rápida, por CPU), `marco(DirFisica) -> &Marco`,
  `memoria_libre() -> u64`. Zonas: `Dma32` (bajo 4 GiB), `Normal`.
- `paginas`: `TablaPaginas` con `mapear(virt, fis, Permisos, Cache) -> Result`,
  `desmapear(virt) -> Option<DirFisica>`, `traducir(virt)`, `proteger`; `Permisos`
  (`LEER`, `ESCRIBIR`, `EJECUTAR`, `USUARIO`, `GLOBAL`), `Cache` (de `comun::llamadas::Cache`).
- `monton`: el asignador global (`alloc` funciona tras `memoria::iniciar`).
- `zona_nucleo`: `reservar_pila(paginas) -> Result<PilaNucleo>` (con guarda),
  `mapear_mmio(DirFisica, largo, Cache) -> Result<DirVirtual>`.
- `tlb`: `vaciar_rango(espacio, inicio, fin)` con IPI a las CPU que usan el espacio.
- `ObjetoMemoria`, `Espacio`, `atender_fallo_pagina(marco, cr2, codigo)`, paginadores y presión: ver la declaración `memoria`.

### `tareas`
- `Hilo`, `Proceso`, `Grupo` (en `Arc`). `hilo_actual() -> Arc<Hilo>`.
- `planificador`: `bloquear(estado)`, `despertar(&Arc<Hilo>)`, `ceder()`,
  `punto_de_preferencia()`, `al_volver_a_usuario(&mut RegistrosGenerales)`.
- `espera::ColaEspera`: `esperar(plazo, interrumpible) -> Result<()>`, `despertar_uno()`, `despertar_todos()`.

### `objetos`
- `trait Objeto: Send + Sync` con `tipo()`, `senales() -> &Senales`, `como_any()`,
  `al_cerrar_ultima_manija()`.
- `Senales`: estado de bits + observadores; `activar(bits)`, `limpiar(bits)`, `esperar(...)`.
- `TablaManijas`: `agregar(Arc<dyn Objeto>, derechos) -> Result<Manija>`,
  `obtener::<T>(Manija, derechos) -> Result<Arc<T>>`, `quitar(Manija)`.

### `fallos`
- `panico(info)`, `fallo_nucleo(marco, motivo) -> !`, `fallo_usuario(hilo, marco, motivo)`.
- `simbolos::nombre_de(direccion) -> Option<(&str, desplazamiento)>`.
- `pila::recorrer(rbp, rip, |direccion| ...)` por punteros de marco.

## Se toca libremente
Los cuerpos de las funciones de cada pieza, mientras cumplan los contratos de
arriba y la declaración de su pieza.

## No tocar sin revisar
- `comun/src/llamadas.rs`: interfaz estable; cambiarla cambia a todos los programas.
- `comun/src/arranque.rs`: contrato cargador-núcleo.
- `nucleo/enlace.ld`: el cargador lee sus segmentos y símbolos.
- Los desplazamientos de `DatosCpu` usados por el ensamblador.

## Dónde tener más cuidado
- El ensamblador de entrada (SWAPGS, pilas IST, SYSRET con RIP no canónico).
- El orden de los candados entre memoria, tareas y objetos.
- Liberar marcos físicos solo después de vaciar el TLB en todas las CPU.

## Pruebas
Las comprobaciones automáticas son opcionales y vienen apagadas
([D-038](../decisiones/D-038.md)). La prueba real es el arranque en la máquina
de César: el programa `inicio` ejercita cada mecanismo y muestra el resultado en pantalla.
