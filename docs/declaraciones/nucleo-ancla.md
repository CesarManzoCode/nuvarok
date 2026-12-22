---
id: nucleo-ancla
tipo: declaracion
capa: base
codigo: nucleo/src/llamadas/ancla.rs y nucleo/src/cpu/msr.rs
depende_de: [comun, nucleo, cpu, fallos, pila-sombra, tareas, objetos, memoria, aparatos, llamadas, seguridad]
decisiones: [D-008, D-021, D-029, D-032, D-035]
errores: []
zonas_protegidas:
  - ruta: nucleo/src/cpu/msr.rs#nuvarok_cpu_leer_msr
    huella: ""
    motivo: "Rutinas en ensamblador cuya instrucción tiene reparo por dirección exacta. Mover la etiqueta, usar la pila antes de la instrucción o agregar un marco hace que un MSR inexistente detenga el núcleo o que la vuelta salte a cualquier parte."
  - ruta: nucleo/src/tareas/proceso.rs#levantar_protecciones
    huella: ""
    motivo: "La máscara nace en 0 y no se hereda. Copiarla al crear un proceso, o leerla de otro que no sea el que llama, da a un programa cualquiera el poder de romper el núcleo."
---

# nucleo-ancla

La parte del ancla que vive en el núcleo: qué protecciones de la base están
levantadas para cada proceso. Cumple que la llave del dueño levanta cualquier
protección, incluida la base ([D-008](../decisiones/D-008.md),
[D-032](../decisiones/D-032.md)). A quién se le da, con qué llave y por cuánto
tiempo lo decide el programa que tiene el recurso, no el núcleo
([D-021](../decisiones/D-021.md)).

## Qué hace y qué promete

- Una máscara atómica por proceso (`Proceso::protecciones_levantadas`,
  `levantada(bit)`, `levantar_protecciones(máscara)`). Nace en 0 y no se hereda.
  Con la máscara en 0 todo se comporta como si esta pieza no existiera.
- Cada bit (`comun::llamadas::proteccion_base`) vale para el proceso **que
  llama**, no para el dueño del objeto:

| Bit | Qué permite | Quién lo mira |
|---|---|---|
| `W_X` (1) | mapear o proteger con escritura y ejecución a la vez en la mitad de usuario | `memoria::espacio` ([memoria](memoria.md)) |
| `MEMORIA` (2) | `MemoriaFisica` sobre RAM que administra el núcleo | `llamadas::aparatos`, `memoria::objeto` |
| `PUERTOS` (4) | `PuertosEs` sobre los puertos del núcleo | `aparatos::puertos` ([aparatos](aparatos.md)) |
| `CONFIGURACION` (8) | `AparatoConfigEscribir` sobre los bits que el núcleo conserva | `aparatos::aparato` |
| `REGISTROS` (16) | `MsrLeer` y `MsrEscribir` | esta pieza |

- Los derechos y recursos que ya pedía cada llamada se siguen pidiendo: el bit
  quita la protección, no reemplaza al recurso.
- Bajar un bit impide lo nuevo. Lo ya obtenido (un mapeo RWX, una memoria
  física, un puerto habilitado) sigue hasta que se suelte o el proceso termine.

### Llamadas
Todas piden un recurso `Ancla` o el raíz. `proceso` = 0 es el que llama; otra
manija pide `LEER_PROPIEDADES` y solo dice cuál: el poder lo da el recurso.

| Llamada | Resultado | Errores propios |
|---|---|---|
| `AnclaInfo(recurso, proceso)` | `rax` = levantadas, `rdx` = las que existen | |
| `AnclaLevantar(recurso, proceso, máscara)` | `rax` = máscara anterior. La máscara es la nueva entera, no se suma | `ArgumentoInvalido` con un bit desconocido; `EstadoIncorrecto` si el proceso terminó |
| `MsrLeer(recurso, cpu, registro)` | `rdx` = valor | los de abajo |
| `MsrEscribir(recurso, cpu, registro, valor)` | | los de abajo |

MSR: `SinDerechos` sin `REGISTROS`; `FueraDeRango` si la CPU no existe,
`EstadoIncorrecto` si no está en línea, `Hardware` si el registro no existe o
no admite el valor.

`AnclaLevantar` y `MsrEscribir` están en `PRIVILEGIADAS`. Además, cada cambio
de máscara (al levantar y al bajar) deja el evento `ANCLA`
([seguridad](seguridad.md)).

### MSR (`cpu::msr`)
`leer(cpu, msr)` y `escribir(cpu, msr, valor)` corren en la CPU pedida con
`ipi::llamar_en`. La instrucción está en una rutina propia; si da #GP,
`fallos::excepcion` pregunta `msr::reparo(rip)` antes que a nadie y sigue en la
salida con error. Los MSR que usa el núcleo van por `cpu::registros`, sin
reparo: ahí un #GP es un error del núcleo y se muestra completo.

## Se toca libremente
Los textos y el orden de las comprobaciones que no cambien qué error sale.

## No tocar sin revisar
- `cpu/msr.rs#nuvarok_cpu_leer_msr` y su par de escritura: el reparo compara la
  dirección exacta de `rdmsr`/`wrmsr`, y la salida con error vuelve con `ret`
  desde la misma pila.
- `tareas/proceso.rs#levantar_protecciones`: ver el motivo arriba.

## Dónde tener más cuidado
- Con un bit levantado el proceso puede romper el núcleo: escribir su RAM, sus
  tablas o sus MSR. Es lo que el dueño pidió; el núcleo no lo filtra.
- Una memoria física sobre RAM administrada no fija, no cuenta ni libera los
  marcos: su dueño los puede soltar y volver a usar mientras el programa mira.
- Esa memoria solo admite la caché normal, que es la del mapa directo. Otra
  caché sobre la misma página daría datos distintos según por dónde se lea.
- Un rango que toque RAM administrada y también algo fuera del mapa directo se
  niega: no habría una sola caché correcta para todo.

## Pruebas
Sección «ancla: protecciones de la base» de `inicio` (`pruebas/ancla_base.rs`).
Para cada bit: negado antes, permitido con él, negado después de bajarlo.
- Llamadas: recurso de otro tipo, bit desconocido, un hijo que nace sin nada,
  máscaras separadas y los tres eventos `ANCLA` esperados.
- `W_X`: escribe y ejecuta funciones propias en una página RWX mapeada así y en
  otra que pasa de RW a RWX.
- `MEMORIA`: lee 64 KiB de RAM del núcleo por mapeo y por `MemoriaLeer`; otra
  caché se niega. Nunca la escribe.
- `PUERTOS`: lee el 0x61.
- `REGISTROS`: `IA32_APIC_BASE` y un MSR inexistente en cada CPU; escribe
  SYSENTER_CS, que Nuvarok no usa, con el valor que tenía.
- `CONFIGURACION` se prueba en la sección `aparatos`, sobre un aparato sin
  riesgo y con el mismo valor leído: comprueba que se acepta y no cambia nada,
  no que un valor distinto llegue a los bits del núcleo.
