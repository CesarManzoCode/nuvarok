# Estado actual del kernel

Archivo de estado del trabajo del kernel completo ([D-049](docs/decisiones/D-049.md)).
La lista completa sale de [I-006](docs/investigacion/externa/I-006.md); la
arquitectura y los contratos, de la declaración [nucleo](docs/declaraciones/nucleo.md).

Última actualización: 2026-12-19.

## Dónde va

Base escrita (cargador, procesador, memoria física y del núcleo, relojes,
ACPI, consola, registro, azar, biblioteca de usuario). En curso la segunda ola:
tareas y planificador, objetos y comunicación con avisos y modo huésped,
segunda mitad de la memoria, fallos y mediciones, intérprete AML.

## Hecho

- Lista completa de lo que hace un kernel de uso general: I-006.
- Investigación del arranque y la consola: I-007.
- Investigación del procesador x86_64 en Zen 3: I-008.
- Investigación de la memoria: I-009.
- Investigación de turnos (I-010), comunicación y modo huésped (I-011), aparatos e IOMMU (I-012), energía (I-013), fallos y mediciones (I-014).
- Esqueleto: espacio de trabajo de Cargo (`comun`, `arranque`, `nucleo`,
  `usuario/biblioteca`, `usuario/inicio`), guion de enlace del núcleo,
  `construir.sh` (genera `imagen/nuvarok.img`), contrato de arranque
  (`comun/src/arranque.rs`) e interfaz estable de llamadas (`comun/src/llamadas.rs`).

## Falta

Marcado `[ ]` pendiente, `[~]` en curso, `[x]` hecho y documentado.

### 1. Arranque y consola
- [x] Cargador UEFI: archivos, GOP, mapa de memoria, tablas de páginas, posiciones aleatorias, reubicación, salto
- [x] Medición del núcleo y programas en el TPM
- [x] Tipografía propia 8×16 y consola de texto sobre el framebuffer desde el primer instante
- [x] Puerto serie si existe
- [x] Opciones del núcleo
- [ ] Servicios de ejecución UEFI (reinicio de respaldo)

### 2. Procesador
- [x] GDT, TSS con IST, IDT, entradas en ensamblador, excepciones
- [x] `syscall`/`sysret`
- [x] Protecciones (NX, SMEP, SMAP, UMIP, WP) y mitigaciones de Zen 3
- [x] Estado vectorial con XSAVE
- [x] APIC local (x2APIC), IOAPIC, vectores
- [x] TSC, HPET, RTC, reloj monotónico y de pared, temporizadores sin tic
- [~] Contadores de rendimiento (PMU) y registros de depuración

### 3. Memoria
- [x] Mapa físico, asignador buddy con listas por CPU y zonas
- [x] Tablas de páginas, PAT, PCID, TLB shootdown
- [x] Montón del núcleo y zona virtual con pilas con guarda; W^X
- [~] Objetos de memoria, espacios por programa, fallos de página
- [~] Copia al escribir, memoria compartida
- [~] Memoria respaldada por contenidos (paginador de modo usuario)
- [~] Falta de memoria: presión, límites por grupo, reserva de emergencia, recuperación
- [~] Aleatorización de los espacios de usuario

### 4. Turnos
- [x] Investigación (I-010)
- [~] Procesos, hilos, grupos
- [~] Planificador por CPU con clases y prioridades, equilibrio, SMT
- [~] Esperar y despertar, herencia de prioridad
- [~] Futex

### 5. Comunicación
- [x] Investigación (I-011); ajustes aplicados a la interfaz
- [~] Llamadas al kernel y copia segura
- [~] Objetos, señales y manijas
- [~] Canales, puertos, eventos, temporizadores de usuario
- [~] Avisos asíncronos y excepciones a usuario
- [~] Modo huésped
- [~] Depuración de otros procesos

### 6. Aparatos
- [x] Tablas ACPI
- [~] Intérprete AML
- [ ] PCI por ECAM, BAR, capacidades
- [ ] MSI y MSI-X, interrupciones entregadas a modo usuario
- [ ] DMA con fijación de páginas
- [ ] IOMMU AMD con remapeo de interrupciones
- [ ] Puertos E/S por proceso

### 7. Energía
- [ ] Reposo de hilos (MWAIT/estados C)
- [ ] Frecuencia según carga (CPPC / estados P)
- [ ] Suspender y reanudar (S3)
- [ ] Apagar y reiniciar

### 8. Rendimiento
- [~] Contabilidad de tiempo y contadores por CPU
- [~] Barra de mediciones en pantalla
- [~] Trazas del núcleo
- [~] Límites y cuotas por grupo

### 9. Fallos
- [~] Pantalla de fallos completa con cadena de llamadas simbolizada
- [~] Parada de las demás CPU por NMI
- [~] Vigilancia de bloqueos
- [~] Machine check
- [x] Registro persistente entre arranques

### 10. Programas
- [ ] Carga del primer programa y paquete de arranque
- [x] Biblioteca de usuario
- [ ] Programa `inicio` que ejercita y muestra cada mecanismo

### 11–17. Multiprocesamiento, seguridad, tiempo compartido, programas ajenos, virtualización, observación, interfaz estable
- [x] Arranque de las demás CPU, IPIs, datos por CPU
- [~] RCU
- [x] Generador aleatorio del núcleo
- [x] Página de tiempo compartida
- [ ] Virtualización AMD-V
- [x] Interfaz estable versionada (`comun/src/llamadas.rs`)

## Imagen

Se genera con `./construir.sh` en `imagen/nuvarok.img`.
