# Estado actual del kernel

Archivo de estado del trabajo del kernel completo ([D-049](docs/decisiones/D-049.md)).
La lista completa sale de [I-006](docs/investigacion/externa/I-006.md); la
arquitectura y los contratos, de la declaración [nucleo](docs/declaraciones/nucleo.md).

Última actualización: 2026-12-20.

## Dónde va

Todas las piezas del núcleo están escritas, integradas en `nucleo/src/main.rs`
y compiladas en `imagen/nuvarok.img`. Primera prueba en la máquina real de
César (2026-12-19): el cargador se congeló al salir de los servicios de
arranque (E-006). Segunda prueba: el congelamiento está dentro de
`ExitBootServices`, que no vuelve. Con toda la memoria propia del cargador
pedida como `LoaderData`, la tercera prueba pasó `ExitBootServices` y el núcleo
arrancó, y se detuvo con un fallo de página al copiar el trampolín, cuya página
no estaba en el mapa directo (E-007). La imagen actual entrega esa página como
`DatosArranque`. Cuarta prueba: el núcleo terminó todo el arranque; quedaron
dos fallos: `inicio` arrancaba con TF y DF encendidas y se detuvo con `#DB`
en su primera instrucción (E-008), y el controlador USB 3 `07:00.3` seguía
haciendo DMA del firmware cuando la IOMMU lo bloqueó (E-009). La imagen
actual arranca los hilos con RFLAGS limpias y quita los controladores USB al
firmware antes de encender la IOMMU. Quinta prueba: ya no hubo `#DB` ni
fallo de DMA, e `inicio` corrió sus pruebas; fallaron los contadores de
rendimiento de un hilo (E-011), las trazas (E-012), la creación de hilos de
la biblioteca (E-013) y la elección de un aparato aislado (E-010); la consola
quedó sin dibujar tras `PantallaObtener` (E-014), `RegistroLeer` se mostró
como bytes crudos (E-015) y el resumen quedaba fuera de la pantalla (E-016).
La imagen de entonces corrigió los siete. Sexta prueba: `inicio` terminó
todas sus pruebas y mostró el resumen al final (108 pruebas, 92 bien, 16 con
fallo). Nueve fallos de avisos venían de `AvisoMascara`, que devolvía en `rax`
una máscara con el bit 63 y se leía como error (E-017); cuatro de excepciones,
del tamaño de las propiedades de excepción (E-018); `MemoriaCache` pedía sobre
RAM lo que la memoria declara rechazado (E-019); la contabilidad de `HiloInfo`
contaba solo el tiempo de usuario (E-020). El fallo número 16 no se leyó en la
pantalla. La imagen de entonces corrigió los cuatro. Séptima prueba: 108
pruebas, 107 bien y 1 con fallo; los cuatro arreglos salieron bien. El fallo
fue de la prueba del canal del depurador, que esperaba la segunda
oportunidad en el canal del proceso y no en el depurador, como fija la
declaración de avisos (E-021). La imagen actual corrige la prueba. Octava
prueba: 108 pruebas, 108 bien, 0 con fallo, 0 no soportadas. Con eso, todas las
partes de la lista están hechas y probadas en la máquina real; lo que sigue lo
dice César ([D-049](docs/decisiones/D-049.md)).

Después de la octava prueba (2026-12-19) se agregaron seis piezas, cada una
con su declaración y su sección en `inicio`: el sistema de archivos FAT
(`fat`, I-021), las variables de UEFI (`efi`, I-016), el depurador del núcleo
(`depurador`, I-017, E-022), el servicio de política de energía
(`politica-energia`, I-018), el administrador de aparatos (`administrador`,
con la vigilancia de presencia del núcleo; I-020, E-023, E-024) y el
cargador dinámico con su programa de prueba (`cargador-dinamico`,
`prueba-dinamica`, I-019). Al juntarlas, las tres formas que traían de cargar
un programa y pasarle manijas quedaron en un solo mecanismo (D-017, E-002):
`ProcesoCargar` y `ProcesoDarManija` en el núcleo y `lanzar` en la
biblioteca, con un solo juego de papeles de manija. Todo compila y está en
`imagen/nuvarok.img`. Novena prueba (2026-12-20): 158 pruebas, 158 bien y
0 con fallo. Con eso, todas las piezas, también las seis agregadas, están
hechas y probadas en la máquina real; lo que sigue lo dice César
([D-049](docs/decisiones/D-049.md)).

El 2026-12-20 se agregaron las piezas de la lista de César de ese día, cada
una con su declaración y su sección en `inicio`: pila sombra, volcado de
fallos, registro de seguridad y canarios (`pila-sombra`, `volcado`,
`seguridad`, I-022); errores de PCIe y de memoria (`errores`, `aparatos`,
I-023); ASPM e hibernación (`aspm`, `hibernacion`, `hibernar`, I-024);
árbol de estadísticas y depuración por red o por USB (`estadisticas`,
`depuracion-red`, `puente-depuracion`, I-025, I-030); disco AHCI (`disco`,
I-026); USB 3 con concentradores y HID (`usb`, I-027); red por el Ethernet
RTL8111H y por el celular con RNDIS (`red`, `usb`, I-028, I-031); sonido HD
Audio y HDMI/DP (`sonido`, I-029). Los manejadores que comparten grupo de
aislamiento corren en un mismo proceso (`anfitrion`, I-012). Todo compila y
está en `imagen/nuvarok.img`; falta su primera prueba en la máquina real.

## Hecho

- Lista completa de lo que hace un kernel de uso general: I-006.
- Investigación del arranque y la consola: I-007.
- Investigación del procesador x86_64 en Zen 3: I-008.
- Investigación de la memoria: I-009.
- Investigación de turnos (I-010), comunicación y modo huésped (I-011), aparatos e IOMMU (I-012), energía (I-013), fallos y mediciones (I-014).
- Todas las piezas de la base con su declaración: cargador, procesador, sincronización, memoria (física, del núcleo, objetos, espacios, fallos de página, paginador, presión), relojes, ACPI con intérprete AML, consola, registro, azar, tareas y planificador, objetos y comunicación, avisos y modo huésped, llamadas y su despacho, aparatos con IOMMU, energía, virtualización, fallos, mediciones, carga de programas.
- Biblioteca de usuario y el primer programa `inicio`, que ejercita y muestra en pantalla cada mecanismo.
- Investigación de las piezas agregadas: variables de UEFI (I-016), depuración del núcleo (I-017), política de energía (I-018), cargador dinámico (I-019), administración de aparatos (I-020), FAT (I-021).
- Piezas agregadas el 2026-12-19, probadas en la novena prueba: `fat`, `efi` (variables), `depurador`, `politica-energia`, `administrador`, `cargador-dinamico` y `prueba-dinamica`; mecanismo único de carga (`ProcesoCargar`, `ProcesoDarManija`, `lanzar`).
- Errores registrados de esta etapa: E-003 a E-024.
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
- [x] Servicios de ejecución UEFI (reinicio y apagado de respaldo)

### 2. Procesador
- [x] GDT, TSS con IST, IDT, entradas en ensamblador, excepciones
- [x] `syscall`/`sysret`
- [x] Protecciones (NX, SMEP, SMAP, UMIP, WP) y mitigaciones de Zen 3
- [x] Estado vectorial con XSAVE
- [x] APIC local (x2APIC), IOAPIC, vectores
- [x] TSC, HPET, RTC, reloj monotónico y de pared, temporizadores sin tic
- [x] Contadores de rendimiento (PMU) y registros de depuración

### 3. Memoria
- [x] Mapa físico, asignador buddy con listas por CPU y zonas
- [x] Tablas de páginas, PAT, PCID, TLB shootdown
- [x] Montón del núcleo y zona virtual con pilas con guarda; W^X
- [x] Objetos de memoria, espacios por programa, fallos de página
- [x] Copia al escribir, memoria compartida
- [x] Memoria respaldada por contenidos (paginador de modo usuario)
- [x] Falta de memoria: presión, límites por grupo, reserva de emergencia, recuperación
- [x] Aleatorización de los espacios de usuario

### 4. Turnos
- [x] Investigación (I-010)
- [x] Procesos, hilos, grupos
- [x] Planificador por CPU con clases y prioridades, equilibrio, SMT
- [x] Esperar y despertar, herencia de prioridad
- [x] Futex

### 5. Comunicación
- [x] Investigación (I-011); ajustes aplicados a la interfaz
- [x] Llamadas al kernel y copia segura
- [x] Objetos, señales y manijas
- [x] Canales, puertos, eventos, temporizadores de usuario
- [x] Avisos asíncronos y excepciones a usuario
- [x] Modo huésped
- [x] Depuración de otros procesos

### 6. Aparatos
- [x] Tablas ACPI
- [x] Intérprete AML
- [x] PCI por ECAM, BAR, capacidades
- [x] MSI y MSI-X, interrupciones entregadas a modo usuario
- [x] DMA con fijación de páginas
- [x] IOMMU AMD con remapeo de interrupciones
- [x] Puertos E/S por proceso

### 7. Energía
- [x] Reposo de hilos (MWAIT/estados C)
- [x] Frecuencia según carga (CPPC / estados P)
- [x] Suspender y reanudar (S3)
- [x] Apagar y reiniciar

### 8. Rendimiento
- [x] Contabilidad de tiempo y contadores por CPU
- [x] Barra de mediciones en pantalla
- [x] Trazas del núcleo
- [x] Límites y cuotas por grupo

### 9. Fallos
- [x] Pantalla de fallos completa con cadena de llamadas simbolizada
- [x] Parada de las demás CPU por NMI
- [x] Vigilancia de bloqueos
- [x] Machine check
- [x] Registro persistente entre arranques

### 10. Programas
- [x] Carga del primer programa y paquete de arranque
- [x] Biblioteca de usuario
- [x] Programa `inicio` que ejercita y muestra cada mecanismo
- [x] Mecanismo único de carga y paso de manijas (`ProcesoCargar`, `ProcesoDarManija`, `lanzar`)
- [x] Cargador dinámico de modo usuario y `prueba-dinamica`

### Piezas agregadas el 2026-12-19 (probadas en la novena prueba)
- [x] Sistema de archivos FAT sobre un disco en memoria (`fat`, I-021)
- [x] Variables de UEFI en tiempo de ejecución (`efi`, I-016)
- [x] Depurador del núcleo: monitor mínimo y gdb remoto por el serie (`depurador`, I-017, E-022)
- [x] Política de energía en modo usuario (`politica-energia`, I-018)
- [x] Administrador de aparatos y vigilancia de presencia (`administrador`, `aparatos`, I-020, E-023, E-024)

### Piezas agregadas el 2026-12-20
- [x] Árbol de estadísticas del núcleo expuesto a los programas: `EstadisticasListar` y `EstadisticasLeer`, recurso `Estadisticas`, funciones en la biblioteca y sección de pruebas en `inicio` (`estadisticas`, I-025, E-031)
- [x] Manejador del disco SATA/AHCI de modo usuario, con GPT y servicio `disco` (`disco`, I-026); el administrador entrega el almacenamiento; sección de pruebas de solo lectura en `inicio`, aún sin probar en la máquina real
- [x] Sonido Intel HD Audio en modo usuario: controladores `1022:15e3` y `1002:1637`, códecs, rutas, PCM y audio HDMI/DP (`sonido`, I-029); compila, sin probar en la máquina real
- [x] Errores de hardware: machine check SMCA, memoria (UMC, ECC) y contadores (`errores`, I-023)
- [x] Errores de PCIe (AER) con `_OSC`, avisos y reinicio del enlace (`aparatos`, I-023)
- [x] Red en modo usuario: manejador del Ethernet Realtek RTL8168/8111, pila IPv4 (ARP, ICMP, UDP, DHCP), servicio con sockets UDP e interfaces externas (`red`, I-028)
- [x] USB 2 y USB 3 en modo usuario: controladores xHCI, concentradores, HID (teclado y ratón) y capa de clases para las que vengan (`usb`, I-027); compilado y probado en `inicio`, falta su primera prueba en la máquina real
- [x] Ahorro de energía de los enlaces PCIe (ASPM) con política elegida desde `politica-energia` (`aspm`, I-024)
- [x] Hibernación (S4): instantánea en el núcleo, formato compartido y restauración en el cargador UEFI; falta el programa que escribe la imagen en el disco (`hibernacion`, I-024)
- [x] Pila sombra del procesador (CET) del núcleo y de los hilos de usuario, con #CP mostrado completo (`pila-sombra`, I-022)
- [x] Registro de eventos de seguridad con lectura y avisos por paquete, y canarios de pila del compilador y al pie de cada pila del núcleo (`seguridad`, I-022)
- [x] Volcado de memoria del fallo del núcleo, entregado a `inicio` en el arranque siguiente (`volcado`, I-022)
- [x] Anfitrión de manejadores: `disco`, `usb`, `red` y `sonido` exponen su servicio como `servir` y los que comparten grupo de aislamiento corren juntos en `anfitrion.elf`, que es el único dueño del grupo; el administrador acepta conexiones del mismo dueño; da a `usb` su conexión con `red` cuando corren juntos (`anfitrion`, I-012, E-045, E-046); compila, sin probar en la máquina real
- [x] Red por el celular Samsung (RNDIS por USB, `04e8:6864`): clase `rndis` en el servicio `usb` que registra su interfaz en el servicio `red`, y sección de pruebas en `inicio` (DHCP y ping a la puerta de enlace); `usb` recibe su conexión con `red` del anfitrión (si comparten proceso) o de `inicio` (`usb`, `red`, `anfitrion`, `inicio`, I-031, E-042, E-043); compila, sin probar con el celular
- [x] Programa que escribe la imagen de hibernación en la partición GPT de hibernación de Nuvarok y entra a S4, con orden de hibernar por canal para `politica-energia` (`ESTADO_SUSPENSION` = 4, orden `HIBERNADOR`) (`hibernar`, I-024); en la máquina de César no hay partición: sin probar una hibernación real
- [x] Eventos de energía para los manejadores de aparatos: una central por proceso y un oyente por manejador en la biblioteca (`biblioteca`, `energia`); `inicio` da a cada manejador, o al `anfitrion` una sola vez, un recurso de energía (`biblioteca`, `anfitrion`, `inicio`, E-048); compila, sin probar con una suspensión ni una hibernación reales
- [x] `disco` atiende `SUSPENDIENDO` (lleva su caché al medio si se escribió) y `REANUDADO`: comprueba cada controlador AHCI y, si no conserva lo que se le programó, lo vuelve a tomar (reinicio, puertos, lista de comandos y FIS en la memoria de DMA que ya tenía, interrupción nueva, IDENTIFY igual); una orden en vuelo cuando el controlador se reinició no se da por buena y se repite (`disco`, E-048); el núcleo vuelve a encender la decodificación de memoria de las funciones PCI al restaurar una hibernación (`aparatos`)
- [x] `usb` atiende `SUSPENDIENDO` y `REANUDADO`: queda quieto antes de dormir y, al reanudar, comprueba cada xHCI y, si perdió su configuración, lo reinicia, rehace sus anillos y vuelve a enumerar los aparatos (`usb`, E-048); compila, sin probar con una suspensión ni una hibernación reales
- [x] `red` atiende `SUSPENDIENDO` y `REANUDADO`: deja la Ethernet quieta antes de dormir y, al reanudar, comprueba que el chip conserva su configuración y, si no, la retoma (anillos, MAC, interrupción, PHY, enlace caído para que se pida DHCP otra vez) (`red`, E-048); compila, sin probar en la máquina real
- [x] `sonido` atiende `SUSPENDIENDO` y `REANUDADO`: detiene sus flujos y deja quietos los controladores HDA antes de dormir y, al reanudar, comprueba cada controlador y, si el firmware lo reinició, lo vuelve a tomar (CRST, CORB y RIRB, interrupción, códecs, rutas, conversores y flujos); los flujos que no se pueden reponer terminan con su avería completa (`sonido`, E-048); compila, sin probar en la máquina real
- [x] `hibernar` y el anfitrión juntos: `hibernar` deja sin congelar el proceso que de verdad corre el servicio de disco (el `anfitrion`, con `usb` y `red` dentro, en la máquina de César), tomado del reparto de manejadores de `inicio` (`hibernar`, `anfitrion`, `inicio`, E-047)
- [x] Cancelación automática de la imagen de hibernación si el proceso que la preparó termina o cierra su recurso sin terminarla (`hibernacion`, I-024); probada en `inicio` con un hijo y con el recurso
- [x] Depuración del núcleo por red y por USB: transporte del depurador entregado a modo usuario (`DepuracionConectar`, `DepuracionIntercambiar`, recurso `Depuracion`; paradas parciales que solo detienen una CPU, vuelta al serie si el transporte se pierde o el núcleo cae), programa `depuracion-red` con su protocolo de paquetes numerados sobre UDP, herramienta `puente-depuracion` para Arch entre gdb y UDP, y sección de pruebas en `inicio` (`depurador`, `depuracion-red`, `puente-depuracion`, I-030, E-041); compila, sin probar en la máquina real
- [x] Depuración por red solo si el usuario la enciende con la opción de arranque `depuracion_red=<clave>` (el núcleo niega `DepuracionConectar` con `modo_depurador::RED` sin ella y entrega la clave con ella); protocolo versión 2 con cada datagrama autenticado con HMAC-SHA-256 escrito en el proyecto, claves de sesión por sentido y contador con ventana contra repeticiones, igual en `puente-depuracion` (`--clave`, `--clave-archivo`); `depuracion-red` recibe su conexión con `red` como los demás clientes (sirve con `red` dentro del anfitrión); el depurador cambia `rip` siempre con la pila sombra, también al escribir registros desde gdb; sección de `inicio` que comprueba sin la opción que el puerto no se abre (`depurador`, `depuracion-red`, `puente-depuracion`, I-030, E-044, E-049); compila, sin probar en la máquina real

### 11–17. Multiprocesamiento, seguridad, tiempo compartido, programas ajenos, virtualización, observación, interfaz estable
- [x] Arranque de las demás CPU, IPIs, datos por CPU
- [x] RCU
- [x] Generador aleatorio del núcleo
- [x] Página de tiempo compartida
- [x] Virtualización AMD-V
- [x] Interfaz estable versionada (`comun/src/llamadas.rs`)

## Imagen

Se genera con `./construir.sh` en `imagen/nuvarok.img`.
