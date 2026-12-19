---
id: arranque
tipo: declaracion
capa: base
codigo: arranque/
depende_de: [comun]
decisiones: [D-011, D-012, D-021, D-029, D-031, D-035, D-045, D-049]
errores: []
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
---

# arranque

Cargador UEFI de Nuvarok (`BOOTX64.EFI`, objetivo `x86_64-unknown-uefi`).
Está escrito en Rust, sin dependencias externas salvo `comun`.

## Qué hace y qué promete

Arranca desde la memoria USB y deja al núcleo corriendo. En orden:

1. Desactiva el perro guardián y toma `tsc_inicio_cargador`.
2. Elige el modo gráfico: 1920×1080 si existe; si no, el de mayor
   resolución con framebuffer lineal; si no se puede cambiar, se queda con el
   actual. Enciende la consola de `comun::texto` y muestra cada paso con su
   resultado desde ese instante.
3. Lee del volumen de arranque `\NUVAROK\NUCLEO.ELF`, todos los archivos de
   `\NUVAROK\PROGRAMAS\` (`inicio.elf` primero, el resto alfabético, nombres en
   minúsculas con extensión) y `\NUVAROK\OPCIONES.TXT` si existe (solo su
   primera línea, UTF-8, hasta 255 bytes). Cada archivo queda en páginas propias.
4. Valida el ELF del núcleo con `comun::elf`. Lo copia a páginas físicas
   contiguas, pone a cero el bss y aplica las reubicaciones
   `R_X86_64_RELATIVE` con una base virtual aleatoria. Cualquier otra
   reubicación es un error.
5. Mide el núcleo y cada programa en el PCR 9 del TPM 2.0 si existe
   `EFI_TCG2_PROTOCOL`. Si no existe, lo dice en pantalla y sigue.
6. Reserva el trampolín bajo 1 MiB, el registro persistente (1 MiB, en la
   primera de `0x0F000000`, `0x1F000000`, `0x3F000000` que se pueda), la pila
   inicial (64 KiB) y las páginas de `InfoArranque`.
7. Sale de los servicios de arranque: pide el mapa y sale sin nada entre
   medias; si la llave quedó vieja, repite. El mapa que entrega es el del
   último `GetMemoryMap`.
8. Arma las tablas de páginas, llena `InfoArranque`, reprograma el PAT, y
   salta al núcleo con la dirección virtual de `InfoArranque` en RDI.

Si algo falla, muestra el error completo en rojo (qué paso, causa, código de
estado de UEFI con su nombre) y se detiene con `hlt`. No reinicia
([D-035](../decisiones/D-035.md)). Un pánico del propio cargador también se
muestra completo.

### Tipos de memoria propios
El cargador reserva con tipos de memoria de UEFI del rango de cargadores
(`0x80000001` en adelante). Así el mapa que devuelve el firmware ya separa
lo propio y se traduce sin tablas auxiliares:

| Tipo UEFI | Tipo de región |
|---|---|
| `0x80000001` | `DatosArranque` (archivos, `InfoArranque`, tablas, pila) |
| `0x80000002` | `Nucleo` |
| `0x80000003` | `RegistroPersistente` |
| `0x80000004` | `Reservada` (trampolín bajo 1 MiB) |
| LoaderCode, LoaderData, BootServices\* | `Recuperable` |

Conventional es `Libre`, ACPI reclaim es `AcpiRecuperable`, ACPI NVS es
`AcpiNvs`, RuntimeServices\* es `ServiciosEjecucion`, MMIO y MMIO de puertos es
`Mmio`, Unusable es `Defectuosa`, Persistent es `Persistente` y el resto es
`Reservada`. La región del framebuffer se superpone como `Pantalla`. Las
regiones se ordenan y se fusionan si son contiguas y del mismo tipo (las de
servicios de ejecución y MMIO, solo si además tienen los mismos atributos).
`atributos_efi` lleva los 32 bits bajos de los atributos de UEFI, y el bit 31
vale 1 si la región tiene `EFI_MEMORY_RUNTIME` (bit 63 en UEFI).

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
- `arranque/src/cpu.rs#saltar_al_nucleo`: no puede crecer más de las dos
  páginas que se mapean en identidad, y no debe leer memoria después de `mov cr3`.
- `arranque/src/paginas.rs#mitad-alta`: si una entrada de la mitad alta
  faltara, el núcleo no podría compartirla.
- `arranque/src/uefi.rs#desplazamientos`: cada estructura de UEFI lleva sus
  comprobaciones de desplazamiento; si se agrega un campo, se agrega la suya.

## Dónde tener más cuidado
- Entre el último `GetMemoryMap` y `ExitBootServices` no puede haber nada
  que reserve memoria ni llame al firmware.
- Después de `ExitBootServices` no se llama a UEFI. Imprimir sigue siendo
  posible porque la consola solo escribe en el framebuffer.
- Los `Archivo` abiertos se cierran al soltarlos: tienen que soltarse antes
  de salir de los servicios de arranque.
- Los datos de UEFI (GUID, desplazamientos) se escribieron de la
  especificación; se confirman con el arranque real ([I-007](../investigacion/externa/I-007.md)).
- Fallo sin pantalla: si no hay modo gráfico con framebuffer lineal, el
  error sale por la salida de texto del firmware.

## Pruebas
La prueba real es arrancar desde la memoria USB en la máquina de César
([D-012](../decisiones/D-012.md)). Cada paso imprime su resultado; el último
mensaje antes del salto muestra la entrada del núcleo, `InfoArranque`, la
pila y la raíz de tablas.
