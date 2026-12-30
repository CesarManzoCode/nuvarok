---
id: arranque
tipo: declaracion
capa: base
codigo: arranque/
depende_de: [comun]
decisiones: [D-011, D-012, D-021, D-029, D-031, D-035, D-045, D-049, D-038, D-056, D-065]
errores: [E-191]
zonas_protegidas:
  - ruta: arranque/src/cpu.rs#saltar_al_nucleo
    huella: ""
    motivo: "Rutina que cambia CR3 y salta al núcleo. Tiene que caber en las páginas que `paginas.rs` mapea en identidad."
  - ruta: arranque/src/paginas.rs#mitad-alta
    huella: ""
    motivo: "Las 256 entradas de la mitad alta de la raíz existen siempre; el núcleo las comparte con todos los espacios de usuario."
  - ruta: arranque/src/uefi.rs#desplazamientos
    huella: ""
    motivo: "Los desplazamientos de las tablas de UEFI están comprobados al compilar contra la especificación."
  - ruta: arranque/src/main.rs#reserva
    huella: ""
    motivo: "Direcciones y tamaños de la región persistente: si cambian, el arranque siguiente no encuentra ni el registro ni el volcado del anterior."
---

# arranque

Cargador UEFI de Nuvarok (`BOOTX64.EFI`, objetivo `x86_64-unknown-uefi`).
Está escrito en Rust, sin dependencias externas salvo `comun`.

## Qué hace y qué promete

Arranca desde el disco en el que está, USB o interno, y deja al núcleo corriendo. En orden:

1. Desactiva el perro guardián y toma `tsc_inicio_cargador`.
2. Elige el modo gráfico: 1920×1080 si existe; si no, el de mayor
   resolución con framebuffer lineal; si no se puede cambiar, se queda con el
   actual. Enciende la consola de `comun::texto` y muestra cada paso con su
   resultado desde ese instante.
   Comprueba la CPU (`cpu::falta_indispensable`: PAT, PGE, APIC, FXSR, SYSCALL,
   NX, y que el firmware no dejara LA57 encendida; en Intel vuelve a mostrar NX si
   el BIOS lo escondió) y dice qué falta. Las páginas de 1 GiB son opcionales. Busca una imagen de
   hibernación (`hibernacion::intentar`, declaración
   [hibernacion](hibernacion.md)): si hay una válida y la máquina es la misma,
   la restaura y no vuelve; si no, sigue con el arranque normal.
3. Lee del volumen de arranque `\NUVAROK\NUCLEO.ELF`, todos los archivos de
   `\NUVAROK\PROGRAMAS\` (`inicio.elf` primero, el resto alfabético, nombres en
   minúsculas con extensión; entre ellos `ARRANQUE.PAQ`, el paquete del
   [catálogo](catalogo.md), y `UCODE-AMD.BIN` y `UCODE-INTEL.BIN`, el microcódigo
   que usa [cpu](cpu.md)) y `\NUVAROK\OPCIONES.TXT` si existe (solo su
   primera línea, UTF-8, hasta 255 bytes). Con la opción `pruebas`
   ([registro](registro.md)) lee además `\NUVAROK\PRUEBAS\`, lo que solo usan las
   pruebas ([D-056](../decisiones/D-056.md)). Anota el GUID de la partición de la
   que arrancó (`InfoArranque.particion`), en cero si el firmware no lo dice. Sin
   `\NUVAROK` usa `\NUVAROK.ANT`, la versión anterior que deja una
   [actualización](instalador.md) cortada, y lo avisa. Con `pruebas` y sin
   `\NUVAROK\PRUEBAS` avisa y sigue. Cada archivo queda en páginas propias.
4. Valida el ELF del núcleo con `comun::elf`. Lo copia a páginas físicas
   contiguas, pone a cero el bss y aplica las reubicaciones
   `R_X86_64_RELATIVE` con una base virtual aleatoria. Cualquier otra
   reubicación es un error.
5. Mide el núcleo y cada programa en el PCR 9 del TPM 2.0 si existe
   `EFI_TCG2_PROTOCOL`. Si no existe, lo dice en pantalla y sigue.
6. Reserva el trampolín bajo 1 MiB, la región persistente (16 MiB en la
   primera de `0x0F000000`, `0x1F000000`, `0x3F000000` que se pueda; si en
   ninguna caben, 1 MiB en la primera que se pueda; el primer MiB es el
   registro y el resto el volcado de fallos, ver [volcado](volcado.md);
   `registro_previo_tamano` dice cuánto se reservó), la pila
   inicial (64 KiB) y las páginas de `InfoArranque`.
7. Busca en la tabla de configuración el RSDP, SMBIOS 3 y la tabla de
   atributos de memoria (`EFI_MEMORY_ATTRIBUTES_TABLE`). Sale de los
   servicios de arranque: pide el mapa y sale sin nada entre medias; si la
   llave quedó vieja, repite. El mapa que entrega es el del último
   `GetMemoryMap`.
8. Arma las tablas de páginas. Lo último que mapea son los servicios de
   ejecución en la zona EFI; con esas tablas aún sin cargar (CR3 sigue siendo
   la identidad del firmware) llama a `SetVirtualAddressMap`. Si algo de ese
   paso falla, lo dice en pantalla en amarillo y sigue sin servicios de
   ejecución (`tabla_sistema_efi` = 0).
9. Llena `InfoArranque`, reprograma el PAT, apaga las páginas globales del
   firmware (`soltar_paginas_globales`; el núcleo las vuelve a encender), y salta al núcleo con la
   dirección virtual de `InfoArranque` en RDI.

Si algo falla, muestra el error completo en rojo (qué paso, causa, código de
estado de UEFI con su nombre) y se detiene con `hlt`. No reinicia
([D-035](../decisiones/D-035.md)). Un pánico del propio cargador también se
muestra completo.

### Tipos de memoria propios
El cargador pide al firmware toda su memoria propia como `LoaderData`, un tipo
estándar de UEFI ([E-006](../errores/E-006.md)): antes usaba tipos del rango
de cargadores (`0x80000001` en adelante) y en la máquina real de César
`ExitBootServices` no volvió. Cada reserva propia se anota en una lista del
cargador (`memoria::reservar_propia`, `reservar_propia_en_cero`,
`liberar_propia`) con el tipo de región que le toca, y al traducir el mapa los
tramos de los descriptores `LoaderData` que son reservas propias toman ese
tipo; el resto del descriptor conserva el suyo y los atributos son los del
descriptor:

| Reserva propia | Tipo de región |
|---|---|
| Archivos, `InfoArranque`, tablas de páginas, pila | `DatosArranque` |
| Imagen del núcleo | `Nucleo` |
| Registro persistente | `RegistroPersistente` |
| Trampolín bajo 1 MiB | `DatosArranque` (el núcleo retiene su marco para siempre; E-007) |

| Tipo UEFI (fuera de las reservas propias) | Tipo de región |
|---|---|
| LoaderCode, LoaderData, BootServices\* | `Recuperable` |

Conventional es `Libre`, ACPI reclaim es `AcpiRecuperable`, ACPI NVS es
`AcpiNvs`, RuntimeServices\* es `ServiciosEjecucion`, MMIO y MMIO de puertos es
`Mmio`, Unusable es `Defectuosa`, Persistent es `Persistente` y el resto es
`Reservada`. La región del framebuffer se superpone como `Pantalla`. Las
regiones se ordenan y se fusionan si son contiguas y del mismo tipo (las de
servicios de ejecución y MMIO, y las que tienen `EFI_MEMORY_RUNTIME`, solo si
además tienen los mismos atributos).
`atributos_efi` lleva los 32 bits bajos de los atributos de UEFI, y el bit 31
vale 1 si la región tiene `EFI_MEMORY_RUNTIME` (bit 63 en UEFI). Si
`SetVirtualAddressMap` aceptó el mapa, cada región con ese bit lleva en
`virtual_efi` su dirección en la zona EFI; si no, 0.

### Tablas de páginas que deja
- **Mapa directo** en `MAPA_DIRECTO_MIN + k·1 GiB` (k aleatorio, de modo que
  toda la memoria quepa antes de `ZONA_NUCLEO_INICIO`). Cubre solo los rangos
  de memoria (todo tipo salvo `Mmio`, `Pantalla` y `Reservada`), con NX,
  escritura y sin usuario. Páginas de 1 GiB donde el GiB entero es memoria
  (si CPUID lo permite), de 2 MiB donde el bloque entero lo es y de 4 KiB en
  los bordes. Nunca hay MMIO mapeado como memoria normal. Las regiones
  `Reservada` pueden contener tablas ACPI: el núcleo las mapea él.
- **Imagen del núcleo** en `IMAGEN_MIN + k·2 MiB` (k aleatorio) con páginas de
  4 KiB y los permisos de cada PT_LOAD (R+X, R, R+W; NX donde no hay X). Un
  segmento escribible y ejecutable a la vez es un error.
- **Pantalla temprana**: el framebuffer completo en `PANTALLA_TEMPRANA` (más
  el desplazamiento dentro de la página) con PWT=1 (índice 1 del PAT, combinación
  de escrituras), NX y escritura. Esa dirección va en `pantalla_virtual`.
- **Servicios de ejecución de UEFI** (`ejecucion.rs`): cada región con
  `EFI_MEMORY_RUNTIME` en `ZONA_EFI_INICIO + (física − base)`, con `base` la
  menor dirección física de esas regiones bajada a 1 GiB (un solo
  desplazamiento: las regiones conservan entre sí distancia y alineación,
  como supone el firmware que reubica una imagen con un solo delta). Si no
  caben en la zona (1 TiB), no hay servicios de ejecución. Páginas de 4 KiB
  con W^X: MMIO RW sin ejecución y sin caché (PCD+PWT, índice 3 del PAT);
  las páginas que describe la tabla de atributos de memoria, sin escritura
  con `EFI_MEMORY_RO` y sin ejecución con `EFI_MEMORY_XP` (una entrada sin
  ninguno de los dos se trata por su tipo); lo demás por el tipo del
  descriptor: código R+X, datos y otros RW sin ejecución. Caché normal si el
  descriptor admite WB; si no, sin caché. Antes de mapear se comprueba que la
  tabla del sistema, la de servicios de ejecución y `SetVirtualAddressMap`
  estén en regiones de ejecución (esta última en código), y que la tabla de
  atributos, si existe, esté bien formada y describa solo regiones de
  ejecución. A `SetVirtualAddressMap` se le entrega el mapa final reducido a
  los descriptores de ejecución, con `VirtualStart` puesto. Tras el éxito,
  `tabla_sistema_efi` es la dirección virtual de la tabla del sistema (el
  firmware convierte sus punteros internos).
- **Identidad temporal** de dos páginas de la rutina de salto, en la mitad
  baja (PML4[0]). El núcleo debe borrar esa entrada pronto.
- **Mitad alta compartida**: las entradas 256 a 511 de la raíz existen todas
  desde el principio, aunque apunten a tablas vacías. El núcleo puede copiar
  esas 256 entradas a la raíz de cada espacio de usuario, y lo que mapee
  después en la mitad alta se ve en todos los espacios.

### Estado de la CPU al entrar al núcleo
Interrupciones apagadas, bandera de dirección en cero, modo largo, CR3 en
`tablas_paginas`, EFER.NXE y CR0.WP encendidos, PAT = `pat::VALOR_MSR`,
RDI = dirección virtual de `InfoArranque`. RSP vale `pila_inicial +
pila_inicial_tamano − 8` y en esa palabra hay un 0 (como si la hubieran llamado).
La GDT y la IDT siguen siendo las del firmware: el núcleo carga las suyas
antes de cualquier otra cosa. `InfoArranque.pila_inicial` es el borde bajo de
la pila.

## Se toca libremente
- Mensajes de pantalla y su redacción.
- El orden de los pasos que no cambia lo que recibe el núcleo.
- Las cotas de reserva de páginas de tablas, mientras alcancen.

## No tocar sin revisar
- `arranque/src/hibernacion.rs`: sus zonas protegidas (la rutina final y
  `invalidar`) están en la declaración [hibernacion](hibernacion.md).
- `arranque/src/cpu.rs#saltar_al_nucleo`: no puede crecer más de las dos
  páginas que se mapean en identidad, y no debe leer memoria después de `mov cr3`.
- `arranque/src/paginas.rs#mitad-alta`: si una entrada de la mitad alta
  faltara, el núcleo no podría compartirla.
- `arranque/src/uefi.rs#desplazamientos`: cada estructura de UEFI lleva sus
  comprobaciones de desplazamiento; si se agrega un campo, se agrega la suya.
- `arranque/src/main.rs#reserva`: las direcciones y tamaños de la región
  persistente (16 MiB y, si no caben, 1 MiB); si cambian, el arranque
  siguiente no encuentra el registro ni el volcado del anterior
  ([volcado](volcado.md)).

## Dónde tener más cuidado
- Entre el último `GetMemoryMap` y `ExitBootServices` no puede haber nada
  que reserve memoria ni llame al firmware.
- Después de `ExitBootServices` solo se llama a `SetVirtualAddressMap`, una
  vez, con las interrupciones apagadas y la identidad del firmware en CR3.
  Al restaurar una imagen de hibernación es `ejecucion::fijar_mismo_mapa`,
  que pide el mismo mapa virtual que calcula `ejecucion::preparar` en un
  arranque normal (sin armar tablas: las del núcleo restaurado ya mapean la
  zona EFI) y devuelve la dirección virtual de la tabla del sistema, que
  debe ser la que tenía el núcleo.
- Lectura de discos: solo `hibernacion` usa Block I/O
  (`Firmware::localizar_manijas`, `ProtocoloBloques`, `MedioBloques`). Lee
  la GPT de cada disco entero y nada más; la única escritura posible es el
  primer bloque de una partición de tipo `comun::hibernacion::GUID_PARTICION`
  con imagen válida (para marcarla usada).
- Reinicio desde el cargador: solo `hibernacion`, si falla después de
  reservar la memoria de la imagen (`ResetSystem` en frío, desplazamiento 104
  de los servicios de ejecución, todavía con los servicios de arranque).
  Imprimir sigue siendo posible porque la consola solo escribe en el
  framebuffer.
- Cada llamada al firmware del tramo final (`GetMemoryMap`, `ExitBootServices`
  y el apagado de interrupciones) se anuncia en pantalla antes y muestra su
  resultado después, para que un congelamiento diga dónde ocurrió
  ([E-006](../errores/E-006.md)). Esas líneas no cambian el mapa ni la llave
  porque la consola solo escribe en el framebuffer.
- La cota de tablas de la zona EFI sale del mapa previo
  (`ejecucion::paginas_de_tablas`). Si el firmware creara regiones de
  ejecución entre ese mapa y el final y no alcanzaran, el paso de servicios de
  ejecución falla solo (es lo último que se mapea) y el arranque sigue.
- Sin tabla de atributos de memoria, una imagen de ejecución entera queda
  como código R+X: si el firmware escribe en sus datos, el núcleo lo verá
  como fallo de página al llamarlo (declaración `efi`).
- Los `Archivo` abiertos se cierran al soltarlos: tienen que soltarse antes
  de salir de los servicios de arranque.
- Los datos de UEFI (GUID, desplazamientos) se escribieron de la
  especificación; se confirman con el arranque real ([I-007](../investigacion/externa/I-007.md)).
- Fallo sin pantalla: si no hay modo gráfico con framebuffer lineal, el
  error sale por la salida de texto del firmware.

- Si existe la variable UEFI `NuvarokMidiendo`, agrega la opción `seguir_midiendo` para que el núcleo mida desde el inicio
  ([D-065](../decisiones/D-065.md); 2026-12-29, sin probar en la máquina real). Solo la lee; la escribe y la borra [sistema](sistema.md).

## Pruebas
La prueba real es arrancar desde la memoria USB en la máquina de César
([D-012](../decisiones/D-012.md)). Cada paso imprime su resultado; el último
mensaje antes del salto muestra la entrada del núcleo, `InfoArranque`, la
pila y la raíz de tablas.
