---
id: maquinas
tipo: declaracion
capa: pieza
codigo: usuario/maquinas/
depende_de: [comun, biblioteca, virtualizacion]
decisiones: [D-011, D-021, D-029, D-030, D-031, D-035, D-045]
errores: []
zonas_protegidas:
  - ruta: usuario/maquinas/src/plataforma/interrupciones.rs#entrar
    huella: ""
    motivo: "Con `preparar` forma el protocolo que impide perder un aviso: el hilo del procesador virtual limpia `aviso`, mira qué hay pendiente y solo entra al invitado si `aviso` sigue limpio; quien levanta algo marca `aviso` y expulsa al que ya está `corriendo`, todo bajo el mismo candado. Romperlo deja un invitado sin su interrupción hasta la próxima salida, o para siempre."
  - ruta: usuario/maquinas/src/plataforma/memoria.rs#puntero
    huella: ""
    motivo: "Único paso de una dirección física del invitado a un puntero del monitor. Las direcciones las elige el invitado: sin la comprobación de tramo y largo, un invitado lee y escribe la memoria del programa anfitrión."
  - ruta: usuario/maquinas/src/monitor/procesador.rs#preparar_entrada
    huella: ""
    motivo: "Decide qué se inyecta. Un vector solo se reconoce (IRR a ISR) si va a entrar en esta misma entrada (IF, sin sombra, sin otro evento); reconocerlo antes lo pierde y lo que falte pide la ventana."
---

# maquinas

La biblioteca con que un programa crea una máquina virtual completa: una PC
con su memoria, sus procesadores, sus aparatos de placa y la carga de la
imagen. El núcleo ([virtualizacion](virtualizacion.md)) solo reparte
procesador y memoria; todo aparato se emula aquí. Es una pieza encima de la
base que cualquier personalidad toma, cambia o ignora
([D-030](../decisiones/D-030.md)). Investigación de base:
[I-046](../investigacion/externa/I-046.md).

## Qué hace y qué promete

Escrita en Rust sin dependencias ([D-029](../decisiones/D-029.md)), sin código
de otro monitor ([D-011](../decisiones/D-011.md)).

### Uso
- `Maquina::nueva(Configuracion { recurso, memoria, procesadores, arranque,
  reiniciar_ante_triple_fallo })`: recurso con `TipoRecurso::Virtualizacion`,
  memoria múltiplo de 4 KiB de al menos 2 MiB, de 1 a 254 procesadores. Sin
  SVM ni VT-x el error lleva `NoSoportado`.
- `bus()` (agregar aparatos `AparatoVirtual` antes de `correr`), `memoria()`,
  `mensajes()` (MSI y MSI-X), `linea(gsi)` (una fuente por llamada; las del
  mismo GSI se suman; 2 es la IRQ 0), `serie()`, `ps2()`,
  `boton_encendido()`.
- `correr()` (una sola vez: carga la imagen y arranca los hilos), `esperar(ms)`,
  `estado()` (`Creada`, `Corriendo`, `Pausada`, `Apagada`, `Detenida`,
  `Fallo(volcado)`), `pausar()`, `reanudar()`, `reiniciar()`, `detener()`
  (también al soltarla), `contadores()`, `volcar(ms)`.
- En `interfaz.rs` está lo que comparten la plataforma y los aparatos:
  `MemoriaInvitado`, `Linea`, `Mensajes`, `AparatoVirtual` (con
  `reiniciar`, llamado en el RESET con los procesadores detenidos) y `Bus`.

### Mapa de la PC (`plataforma/mapa.rs`)
RAM baja hasta 640 KiB y desde 768 KiB hasta 3 GiB, el resto desde 4 GiB;
tablas ACPI en 0xE0000; PCI MMIO 0xC0000000 (512 MiB) y puertos
0x1000-0xFFFF; ECAM 0xE0000000 (un bus); IOAPIC 0xFEC00000, HPET 0xFED00000,
APIC local 0xFEE00000; PM1 0x600, temporizador PM 0x608, reinicio 0xCF9.
INTx de PCI: GSI `16 + (ranura + patilla) % 4`.

### Aparatos de la placa
- **APIC local** xAPIC y x2APIC: prioridades (TPR, PPR, ISR), IPI con sus
  atajos, menor prioridad, temporizador de un disparo, periódico (periodo
  mínimo 20 us) y por plazo de TSC, a 1 GHz. INIT y SIPI.
- **IOAPIC** de 24 patillas (versión 0x20, con EOI) y par **8259** con ELCR;
  el PIC llega al procesador 0 por LINT0.
- **PIT 8254** (tres canales, puerto 0x61), **RTC/CMOS** (hora del anfitrión
  en UTC más el ajuste del invitado; la RAM sobrevive al reinicio; periódica,
  alarma y actualización en la IRQ 8), **HPET** (100 MHz, tres comparadores,
  nivel, flanco, MSI y reemplazo heredado).
- **Serie 16550A** en 0x3F8 (IRQ 4): el anfitrión envía y recibe bytes.
  **8042** con teclado (juego 2 con traducción, IRQ 1) y ratón con rueda
  (IRQ 12).
- **ACPI**: temporizador PM, PM1 con botón de encendido por SCI (IRQ 9) y
  apagado por `SLP_EN` con el tipo de `\_S5`. Reinicio por 0xCF9, 0x92 y el
  8042.
- Tablas RSDP, XSDT, FADT, FACS, DSDT (AML propio), MADT, HPET y, si hay
  ECAM en el bus, MCFG.

### Arranque (`Arranque`)
- `Plano`: bytes bajo 640 KiB que empiezan en modo real (no hay BIOS: ni
  servicios `int` ni tabla de vectores puesta).
- `Pvh`: ELF de 64 bits con la nota `XEN_ELFNOTE_PHYS32_ENTRY`, línea de
  órdenes y módulos.
- `BzImage`: protocolo de arranque de x86 2.06 o posterior, entrada de 32
  bits, línea de órdenes e initrd.

No hay firmware de UEFI ni de BIOS: lo que exija uno (un Windows, un cargador
de disco) no arranca.

### Monitor
- Un hilo por procesador virtual, uno de temporizadores y uno que atiende
  reinicio, apagado y fallos.
- Interrupciones: los controladores viven en el monitor. Antes de entrar se
  inyecta por `EventosInvitado.inyectar`; si el invitado no puede recibir se
  pide `control::VENTANA`; con algo tapado por el TPR se interceptan las
  escrituras de CR8.
- CPUID (`monitor/cpuid.rs`): el del anfitrión sin MONITOR, VMX/SVM,
  los MSR de microcódigo de Intel, AMX, Key Locker, UINTR, PKS, rendimiento, XSAVES ni estado térmico o de energía, con la topología de la
  máquina (un hilo por núcleo) y la firma «NuvarokVMM».
- MSR (`monitor/msr.rs`): APIC, x2APIC, TSC, plazo de TSC, EFER, PAT, MTRR,
  TSC_AUX y la configuración de AMD que un núcleo consulta; lo demás, #GP y
  se cuenta.
- MMIO: decodificador propio (`monitor/decodificador.rs`) de MOV en sus
  formas, MOVZX, MOVSX, MOVSXD, aritmética y lógica, TEST, CMP, XCHG, XADD,
  CMPXCHG, NEG, NOT, INC, DEC, BT y familia, y las cadenas MOVS, STOS y LODS
  con REP, en 16, 32 y 64 bits. Puertos también con INS, OUTS y REP.
- Accesos de un procesador a memoria del invitado: por sus tablas de páginas
  (`monitor/paginacion.rs`), con #PF si no traducen.
- En pausa no avanzan ni el tiempo virtual ni el TSC del invitado.
- Lo que no se puede atender detiene la máquina con un volcado de registros,
  segmentos, código, pila y controladores
  ([D-035](../decisiones/D-035.md)).

## Se toca libremente
- Límites (tanda de cadenas, topes de colas, periodos mínimos), textos de
  volcados y errores, qué MSR de configuración se aceptan sin efecto.
- Formas nuevas en el decodificador, siempre que lo no reconocido siga dando
  `None`.

## No tocar sin revisar
- **`Interrupciones::preparar`/`entrar`**: ver la zona protegida. Orden de
  candados: el de un aparato puede estar tomado al entrar al de las
  interrupciones; este nunca llama a un aparato.
- **`Ram::puntero`**: ningún otro código convierte direcciones del invitado
  en punteros.
- **`preparar_entrada`**: ver la zona protegida.
- Los números de `plataforma/mapa.rs` están a la vez en las tablas ACPI, el
  e820 y los aparatos: se cambian ahí y solo ahí.

## Dónde tener más cuidado
- Un procesador virtual solo lo corre y lo lee el hilo que lo creó: lo que
  otro hilo quiera de él (volcado, pausa, INIT) se le pide por el tejido.
- El estado de sistema se escribe entero y vacía el TLB del invitado: solo
  cuando cambió.
- `Control::pedir` toma el candado de la situación y después despierta por el
  de las interrupciones; no se llama con el segundo tomado.
- El byte de 0xCF9 se atiende antes del bus (cae dentro de los puertos de
  configuración PCI).
- Las tablas PVH y el e820 usan memoria baja fija (0x500, 0x6000-0x8FFF,
  0x20000): una imagen no debe cargarse ahí.

## Pruebas
Sección «máquinas virtuales» de `inicio` (`pruebas/maquinas.rs`), con
invitados propios cuyo fuente y bytes están en `pruebas/maquinas/invitado.rs`:
programa plano en modo real (serie, IRQ por el PIC, apagado); CPUID, MSR, #GP
y APIC; cada forma de instrucción sobre MMIO en 32 bits y en modo largo (con
CR8 y DR); temporizador del APIC en sus tres modos, TPR y x2APIC; PIT por PIC
y por IOAPIC; HPET; RTC; serie con interrupción; teclado y ratón; dos
procesadores con INIT, SIPI, IPI y NMI; tablas ACPI y apagado; botón de
encendido; pausa; reinicios; triple fallo. Cada una con plazo. Los arranques
`Pvh` con módulos y `BzImage` no tienen prueba con un núcleo real.

Fecha de esta declaración: 2026-12-21.
