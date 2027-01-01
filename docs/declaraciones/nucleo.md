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
  - ruta: nucleo/src/main.rs#entrada_nucleo
    huella: ""
    motivo: "Primera instrucción del núcleo, desnuda: elige el canario de pila antes de cualquier función protegida (declaración seguridad). Una función de Rust con marco protegido antes, o un cambio del canario después, detiene el núcleo al volver."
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
| `main.rs` | — | `entrada_nucleo` (desnuda: elige el canario de pila y salta a `arrancar_nucleo`), orden de arranque |
| `sinc/` | `sinc` | `Candado<T>`, `Una<T>`, `Cerrojo<T>`, `Rcu` |
| `registro.rs` | `registro` | registro del núcleo en memoria, persistente entre arranques; macros `info!`, `aviso!`, `error!`, `depurar!` |
| `consola/` | `consola` | texto sobre el framebuffer y puerto serie |
| `cpu/` | `cpu` | registros, GDT/TSS, IDT, entradas en ensamblador, excepciones, llamadas, cambio de contexto, FPU, por CPU, SMP, APIC, IOAPIC, vectores, microcódigo, identidad, erratas, mitigaciones |
| `reloj/` | `reloj` | TSC, HPET, RTC, reloj monotónico y de pared, temporizadores por CPU, página de tiempo |
| `acpi/` | `acpi` | tablas e intérprete AML |
| `memoria/` | `memoria` | memoria física, tablas de páginas, montón, zona del núcleo, objetos de memoria, espacios, fallos de página, TLB, paginadores, presión |
| `tareas/` | `tareas` | procesos, hilos, planificador, esperas, futex, grupos |
| `objetos/` | `objetos` | objeto, señales, manijas, canal, puerto, evento, temporizador, excepciones |
| `llamadas/` | `llamadas` | tabla de llamadas, copia segura usuario↔núcleo |
| `avisos/` | `avisos` | avisos asíncronos y modo huésped |
| `aparatos/` | `aparatos` | PCI, MSI/MSI-X, interrupciones a usuario, DMA; ahorro de los enlaces PCIe en `aparatos/aspm.rs` (pieza `aspm`) |
| `aparatos/iommu/` | `iommu` | IOMMU: AMD-Vi e Intel VT-d |
| `energia/` | `energia` | reposo de CPU, frecuencia, suspensión, apagado, reinicio; hibernación en `energia/hibernacion.rs` (pieza `hibernacion`) |
| `estadisticas/` | `estadisticas` | árbol de nodos con nombre con lo que el núcleo mide, listar y leer, sin candados con espera |
| `efi.rs` | `efi` | servicios de ejecución de UEFI: `ResetSystem` como respaldo del reinicio y del apagado, y variables del firmware (NVRAM) |
| `medicion/` | `medicion` | contadores, latencias, barra en pantalla, PMU, trazas |
| `errores/` | `errores` | errores de hardware fuera de #MC: bancos de machine check, errores del firmware (APEI), memoria (UMC, ECC), contadores y avisos |
| `fallos/` | `fallos` | pantalla de fallos, cadena de llamadas, símbolos, vigilancia |
| `depurador/` | `depurador` | paradas con monitor mínimo o gdb remoto por el serie o por un transporte de modo usuario (paradas parciales), puntos de parada de software y de hardware, paso a paso |
| `programas/` | `programas` | carga del primer programa y paquete de arranque; carga de un static-pie en otro proceso (`ProcesoCargar`) |
| `azar.rs` | `azar` | generador aleatorio criptográfico |
| `virtualizacion/` | `virtualizacion` | AMD-V e Intel VT-x con tablas anidadas |
| `seguridad/` | `seguridad` | registro de eventos de seguridad, canarios de pila, pruebas de protección |
| `cpu/pila_sombra.rs`, `tareas/pila_sombra.rs` | `pila-sombra` | pila sombra del procesador (CET) del núcleo y de usuario |
| `fallos/volcado.rs` | `volcado` | volcado de memoria de un fallo del núcleo |

`smbios.rs` copia al arrancar las estructuras SMBIOS 3 (marca, modelo y placa) para la llamada `EquipoSmbios`.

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

La API exacta de cada pieza ya escrita está en su propia declaración: `sinc`,
`cpu`, `memoria`, `reloj`, `acpi`, `ioapic`, `consola`, `registro`, `azar`,
`comun` y `arranque`. Aquí van los contratos que cruzan piezas y los que
todavía no tienen declaración propia. Los nombres son exactos.

### Llamadas (`nucleo/src/llamadas/`)
- `llamadas::Salida { Valores(rax, rdx), MarcoCambiado }`, `Resultado = Result<Salida, Error>`,
  `Manejador = fn(&mut MarcoInterrupcion) -> Resultado`, `argumentos(&marco) -> [u64; 6]`,
  `a_u32`, `a_largo`, `dejar_resultado`.
- Cada llamada `Llamada::NombreEnCamello` tiene su manejador `pub fn nombre_en_serpiente(marco: &mut MarcoInterrupcion) -> Resultado`
  en el archivo de su dominio:
  - `llamadas/objetos.rs`: `Manija*`, `Objeto*`, `ConsolaEscribir`, `RegistroLeer`, `AzarObtener`, `AzarAgregar`, `RecursoDerivar`.
  - `llamadas/tiempo.rs`: `Reloj*`, `Dormir`, `Temporizador*`.
  - `llamadas/comunicacion.rs`: `Canal*`, `Puerto*`, `Evento*`, `ParEventosCrear`.
  - `llamadas/avisos.rs`: `Aviso*`, `Huesped*`, `RangoReparo`, `ProcesoCanalExcepciones`, `HiloCanalExcepciones`, `GrupoCanalExcepciones`.
  - `llamadas/tareas.rs`: `Proceso*` (salvo los de memoria y excepciones), `Hilo*`, `Grupo*`, `Futex*`.
  - `llamadas/memoria.rs`: `Memoria*`, `Espacio*`, `Paginador*`, `PaginaTiempo`, `ProcesoLeerMemoria`, `ProcesoEscribirMemoria`.
  - `llamadas/aparatos.rs`: `Aparato*` (con `AparatoEventos`), `DominioFijar`, `Interrupcion*`, `PuertosEs`, `PantallaObtener`, `Acpi*`.
  - `llamadas/energia.rs`: `Energia*`.
  - `llamadas/medicion.rs`: `Mediciones*`, `Contadores*`, `Traza*`, `DepuradorProbar`.
  - `llamadas/virtualizacion.rs`: `Maquina*`, `ProcesadorVirtual*`.
  - `llamadas/efi.rs`: `EfiVariable*`, `EfiVariablesInfo`.
  - `llamadas/estadisticas.rs`: `EstadisticasListar`, `EstadisticasLeer`.
  - `llamadas/errores.rs`: `Errores*`, `AparatoErrores`.
  - `llamadas/depuracion.rs`: `DepuracionConectar`, `DepuracionIntercambiar` (transporte del depurador; ver `depurador`).
- `llamadas::despachar(&mut MarcoInterrupcion)` (en `llamadas/despacho.rs`): si el hilo
  está en modo huésped, la llamada es del huésped y sale con `avisos::huesped::salir(marco, SalidaHuesped::Llamada)`;
  si no, enmascara el número contra especulación, llama al manejador con un `match` de llamadas directas,
  deja el resultado y cuenta la llamada por CPU.
- `llamadas::usuario`: `leer::<T: Plano>`, `escribir`, `leer_arreglo`, `escribir_arreglo`,
  `leer_bytes`, `leer_en`, `escribir_bytes`, `leer_texto`, `poner_cero`, `leer_u32`,
  `comparar_intercambiar_u32`. Nunca con un `Candado` tomado.

### Objetos (`nucleo/src/objetos/`)
- `trait Objeto: Any + Send + Sync`: `tipo() -> TipoObjeto`, `id() -> u64`, `senales() -> &Senales`,
  `id_relacionado() -> u64` (0 por defecto), `al_cerrar_ultima_manija(&self)` (nada por defecto),
  `derechos_por_defecto() -> u32`.
- `objetos::nuevo_id() -> u64` (único, nunca se repite).
- `objetos::como<T: Objeto>(Arc<dyn Objeto>) -> Result<Arc<T>, Error>` (`TipoIncorrecto` si no lo es).
- `Senales`: `new(iniciales)`, `estado() -> u32`, `cambiar(limpiar, poner)`, `activar(bits)`, `limpiar(bits)`,
  `pulsar(bits)` (actividad sin cambio de estado), `esperar(mascara, plazo) -> Result<u32, Error>`
  (interrumpible por avisos), `agregar_observador`, `quitar_observador` (para esperas asíncronas y múltiples).
- `TablaManijas`: `new()`, `agregar(Arc<dyn Objeto>, derechos) -> Result<Manija, Error>`,
  `obtener(Manija) -> Result<(Arc<dyn Objeto>, u32), Error>`,
  `obtener_como::<T>(Manija, derechos_requeridos) -> Result<Arc<T>, Error>`,
  `quitar(Manija) -> Result<(Arc<dyn Objeto>, u32), Error>`, `cerrar_todas()`, `cantidad()`.
  La manija lleva índice y generación; al cerrar la última manija de un objeto se llama a `al_cerrar_ultima_manija`.
- Objetos de comunicación: `Canal`, `Puerto` (`encolar(Paquete) -> Result<(), Error>` que usan
  interrupciones, paginadores y esperas asíncronas), `Evento`, `ParEventos`, `TemporizadorUsuario`, `Excepcion`.

### Tareas (`nucleo/src/tareas/`)
- `Proceso` (implementa `Objeto`): `id()`, `nombre()`, `espacio() -> &Arc<memoria::Espacio>`,
  `manijas() -> &TablaManijas`, `grupo() -> &Arc<Grupo>`, `terminar(codigo)`, `esta_terminado()`,
  `hilos()`, `mapa_puertos()` (permisos E/S), `rangos_reparo()`, `simbolos()`.
- `Hilo` (implementa `Objeto`): `id()`, `proceso() -> &Arc<Proceso>`, `nombre()`, `estado()`,
  `avisos() -> &EstadoAvisos` (máscara, pendientes, manejador, expulsión pendiente: lo llena `avisos`),
  `huesped() -> &EstadoHuesped` (lo usa `avisos::huesped`), `area_vectorial()`, `cpu_actual()`.
- `tareas::hilo_actual() -> Arc<Hilo>` (pánico si no hay), `tareas::hilo_actual_opcional() -> Option<Arc<Hilo>>`,
  `tareas::proceso_actual() -> Option<Arc<Proceso>>`.
- `tareas::al_volver_a_usuario(&mut MarcoInterrupcion)`: con interrupciones apagadas; atiende la
  reprogramación pendiente, llama a `avisos::al_volver_a_usuario(marco)` y termina el hilo si se le pidió.
- `planificador`: `bloquear()`, `despertar(&Arc<Hilo>)`, `ceder()`, `punto_de_preferencia()`, `bucle_inactivo() -> !`.
- `espera::ColaEspera`: `esperar(plazo, Interrumpible) -> Result<(), Error>`, `esperar_mientras(condición, plazo, modo)`,
  `despertar_uno()`, `despertar_todos()`, `despertar_con(motivo)`. `Interrumpible::{Si, No, SoloTerminar}`.
  Interrupción por aviso: `Error::Interrumpido`; por plazo: `Error::PlazoVencido`.
- `sinc::Cerrojo<T>` (durmiente, con herencia de prioridad) y `sinc::rcu` los escribe `tareas`.
- `futex`: tabla de esperas por clave (privada: espacio + dirección; compartida: objeto de memoria + desplazamiento).

### Memoria, segunda mitad
- `ObjetoMemoria` (implementa `Objeto`), `Espacio` (implementa `Objeto`), `Paginador`.
- `Espacio::nuevo(con_huesped: Option<(u32, u32)>) -> Result<Arc<Espacio>, Error>` (ranuras `[inicio, fin)` de la zona huésped;
  con inicio mayor que fin dan la vuelta y la anfitriona queda en medio),
  `Espacio::activar_en_esta_cpu(&self, huesped: bool)` (carga CR3 con PCID: raíz unificada o raíz huésped),
  `Espacio::desactivar_en_esta_cpu(&self)`, `mapear(...)`, `desmapear`, `proteger`, `consultar`,
  `leer(dir, &mut [u8])`, `escribir(dir, &[u8])` (para depuradores, sin pasar por el espacio actual).
- `memoria::fallo::fallo_de_pagina(&mut MarcoInterrupcion)`: resuelve demanda, copia al escribir y paginadores;
  si no se puede en modo usuario, llama a `avisos::excepcion_de_usuario(marco, Excepcion)`;
  en modo núcleo, busca recuperación (`cpu::usuario::buscar_recuperacion`) o llama a `fallos::fallo_nucleo`.
- `memoria::presion`: niveles, avisos a grupos, reserva de emergencia.

### Avisos y modo huésped (`nucleo/src/avisos/`)
- `avisos::Excepcion { vector: u8, codigo: u64, direccion: u64, motivo_fallo: u32 }`.
- `avisos::excepcion_de_usuario(&mut MarcoInterrupcion, Excepcion)`: orden de entrega:
  salida del huésped → manejador de avisos del hilo → canal de depurador → canal del hilo → del proceso
  → de los grupos → el proceso termina y `fallos::fallo_de_programa` lo muestra completo.
- `avisos::al_volver_a_usuario(&mut MarcoInterrupcion)`: entrega avisos pendientes (arma el `MarcoAviso`)
  o sale del huésped por aviso o expulsión.
- `avisos::enviar(&Arc<Hilo>, numero, dato, remitente)`: marca pendiente y despierta esperas interrumpibles.
- `avisos::huesped::{entrar, salir, expulsar}`.

### Fallos (`nucleo/src/fallos/`)
- `fallos::excepcion(&mut MarcoInterrupcion)`: excepción del procesador que no es fallo de página;
  primero `depurador::excepcion` (sus #DB y #BP); si no es suya y vino de usuario, la pasa a
  `avisos::excepcion_de_usuario`; si vino del núcleo, `fallo_nucleo`.
- `fallos::nmi` entrega la NMI de pausa a `depurador::en_pausa`.
- La pantalla de fallo tiene el bloque «depurador» (`depurador::escribir_caida`: si había un
  transporte de modo usuario, dice que quedó caído y que el depurador vuelve al serie) y, al
  terminar los bloques, llama una vez a `depurador::tras_caida` (sesión por el serie sobre el
  marco del fallo si el depurador estaba activo).
- `fallos::nmi`, `fallos::machine_check`, `fallos::bloqueo_candado(direccion, cpu) -> !`,
  `fallos::fallo_nucleo(&MarcoInterrupcion, &str) -> !`, `fallos::fallo_de_programa(&Arc<Hilo>, &MarcoInterrupcion, &Excepcion)`,
  `#[panic_handler]`.

### Enlaces entre tareas, avisos, objetos y memoria
- `avisos` define `avisos::EstadoAvisos` (`const fn nuevo()`: todos los avisos enmascarados;
  `hay_pendiente_no_enmascarado() -> bool`, `expulsion_pendiente() -> bool`) y
  `avisos::huesped::EstadoHuespedHilo` (`const fn nuevo()`, `en_huesped() -> bool`).
  `tareas::Hilo` los guarda como campos y los expone con `avisos()` y `huesped()`.
  `ColaEspera` consulta `hay_pendiente_no_enmascarado()` bajo su candado antes de dormir y al despertar.
- `avisos` define `avisos::CanalesExcepcion` (`const fn nuevo()`; ranuras de canal de depurador y normal)
  y `avisos::RangosReparo` (`const fn nuevo()`; hasta 16 rangos). `Proceso` guarda
  `canales_excepcion()` y `rangos_reparo()`; `Hilo` y `Grupo` guardan `canales_excepcion()`.
- `objetos::Canal::escribir_nucleo(bytes: Vec<u8>, manijas: Vec<(Arc<dyn Objeto>, u32)>) -> Result<(), Error>`
  para mensajes que arma el núcleo (excepciones, mensaje inicial).
- `memoria::ObjetoMemoria::nueva_anonima_de(tamano, redimensionable, Option<Arc<Grupo>>)`:
  memoria anónima cargada a un grupo dado y no al del proceso actual (la usa
  `programas` para que la imagen que pone `ProcesoCargar` la pague el grupo
  del proceso cargado).
- `objetos::Recurso` (tipo `TipoRecurso`) es el recurso privilegiado; `Recurso::raiz()` crea el raíz;
  `objetos::recurso::exigir(manija, TipoRecurso) -> Result<Arc<Recurso>, Error>` lo comprueba para cada llamada
  privilegiada (vale el raíz o uno derivado de ese tipo). `RecursoDerivar` está en `llamadas/objetos.rs`.
- `tareas::Grupo`: `cargar_memoria(bytes) -> Result<(), Error>` (`SinMemoria` sobre el límite duro;
  activa `PRESION_MEMORIA` sobre el blando), `descargar_memoria(bytes)`, `senales()`. `memoria` carga cada
  página confirmada al grupo del proceso que creó el objeto.
- Cambio de hilo: `tareas` llama a `proceso.espacio().activar_en_esta_cpu(hilo.huesped().en_huesped())`
  y `desactivar_en_esta_cpu()` del anterior; guarda y restaura `AreaVectorial`, `FS_BASE`, `KERNEL_GS_BASE`;
  pone `percpu::fijar_pila_nucleo`; aplica `barrera_prediccion()` al cambiar de espacio y el mapa de puertos.
- Una interrupción del temporizador mientras corre código huésped no lo saca del modo huésped: el hilo
  vuelve después al huésped. Solo salen del huésped `syscall`, excepciones, avisos y expulsiones.
- `tareas::Proceso::simbolos() -> &Candado<Option<SimbolosPrograma>>` con
  `SimbolosPrograma { memoria: Arc<ObjetoMemoria>, desplazamiento: u64, largo: u64, base: u64 }`.

## Se toca libremente
Los cuerpos de las funciones de cada pieza, mientras cumplan los contratos de
arriba y la declaración de su pieza.

## No tocar sin revisar
- `comun/src/llamadas.rs`: interfaz estable; cambiarla cambia a todos los programas.
  El 2026-12-19 se agregaron al final, sin mover nada, las llamadas
  `EfiVariableLeer` (233), `EfiVariableEscribir` (234), `EfiVariableSiguiente`
  (235), `EfiVariableBorrar` (236), `EfiVariablesInfo` (237) (ver `efi`),
  `DepuradorProbar` (238) (ver `depurador`), `ProcesoCargar` (239) y
  `ProcesoDarManija` (240) (el mecanismo único de carga y paso de manijas; ver
  `programas` y `tareas`) y `AparatoEventos` (241) (ver `aparatos`), con
  `CANTIDAD_LLAMADAS` = 242; el recurso `TipoRecurso::VariablesEfi` (12); la
  señal `senales::RETIRADO` (bit 11); el paquete `paquete::APARATO` (9); los
  papeles `CANAL` (8), `RECURSO` (9), `EJECUTABLE` (10) y `BIBLIOTECA` (11);
  `ProgramaCargado`, `MAX_BYTES_PROGRAMA`, `EntornoDinamico` con
  `VERSION_ENTORNO_DINAMICO` y `RESERVA_BLOQUE_HILO` (ver
  `cargador-dinamico`), y los campos `retirado` y `padre` de `InfoAparato`.
  El 2026-12-20 se agregaron al final las llamadas `SeguridadLeer` (242),
  `SeguridadSuscribir` (243), `SeguridadInfo` (244), `SeguridadProbar` (245)
  y `HiloPilaSombra` (246), con `CANTIDAD_LLAMADAS` = 247; el recurso
  `TipoRecurso::Seguridad` (13); el paquete `paquete::SEGURIDAD` (11); el
  papel `VOLCADO_PREVIO` (12); `EventoSeguridad`, `InfoSeguridad`,
  `InfoPilaSombra` y `TESTIGO_AVISO_PILA_SOMBRA` (ver `seguridad` y
  `pila-sombra`), y el módulo `comun::volcado` (ver `volcado`).

  El 2026-12-20 se agregaron al final, sin mover nada, `ErroresContadores`
  (248), `ErroresSuscribir` (249), `ErroresAer` (250) y `AparatoErrores`
  (251) (ver `errores` y `aparatos`), con `CANTIDAD_LLAMADAS` = 252; el
  recurso `TipoRecurso::ErroresHardware` (14); el paquete
  `paquete::ERROR_MEMORIA` (10) con `error_memoria`; los eventos de aparato
  `ERROR_CORREGIBLE` (8), `ERROR_NO_CORREGIBLE` (9) y `RECUPERACION` (10);
  `ContadoresErrores`, `ContadorCanal`, `EstadoAer` e `interrupcion_aer`.

  El 2026-12-20 se agregaron `EstadisticasListar` (256) y `EstadisticasLeer`
  (257), con `CANTIDAD_LLAMADAS` = 258, el recurso `TipoRecurso::Estadisticas`
  (16) y el módulo `comun::estadisticas` (ver `estadisticas`).

  El 2026-12-20 se agregaron `DepuracionConectar` (258) y
  `DepuracionIntercambiar` (259), con `CANTIDAD_LLAMADAS` = 260, el recurso
  `TipoRecurso::Depuracion` (17), el tipo de objeto
  `TipoObjeto::TransporteDepuracion` (23) y `MAX_INTERCAMBIO_DEPURACION`
  (ver `depurador`).

}

/// Cantidad de entradas de la tabla de llamadas (mayor número + 1).
pub const CANTIDAD_LLAMADAS: usize = 259;
- `comun/src/arranque.rs`: contrato cargador-núcleo.
- `nucleo/enlace.ld`: el cargador lee sus segmentos y símbolos.
- `nucleo/src/main.rs#entrada_nucleo`: en ensamblador, sin pila propia de
  Rust; elige el canario de pila y salta a `arrancar_nucleo` ([seguridad](seguridad.md)).
- Los desplazamientos de `DatosCpu` usados por el ensamblador.

## Dónde tener más cuidado
- El ensamblador de entrada (SWAPGS, pilas IST, SYSRET con RIP no canónico).
- El orden de los candados entre memoria, tareas y objetos.
- Liberar marcos físicos solo después de vaciar el TLB en todas las CPU.

- `construir.sh` compila el núcleo con `-Z stack-protector=strong`
  (`RUSTC_BOOTSTRAP=1`) y `--cfg nuvarok_protector_pila`; el canario lo elige
  `entrada_nucleo` antes de cualquier función de Rust ([seguridad](seguridad.md)).
- La pila sombra del núcleo ([pila-sombra](pila-sombra.md)): todo
  ensamblador que cambie de pila, de `rip` o salte sin `ret` debe respetarla.

## Pruebas
Las comprobaciones automáticas son opcionales y vienen apagadas
([D-038](../decisiones/D-038.md)). La prueba real es el arranque en la máquina
de César: el programa `inicio` ejercita cada mecanismo y muestra el resultado en pantalla.
