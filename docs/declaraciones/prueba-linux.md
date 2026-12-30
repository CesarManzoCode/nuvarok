---
id: prueba-linux
tipo: declaracion
capa: personalidad
codigo: usuario/prueba-linux
depende_de: []
decisiones: [D-011, D-029, D-035, D-038]
errores: [E-462]
zonas_protegidas:
  - ruta: usuario/prueba-linux/src/main.rs#global_asm
    huella: ""
    motivo: "`_start` reubica el programa independiente antes de correr Rust; un desplazamiento mal puesto no falla al compilar y hace que toda prueba con el PIE muera sin decir nada."
---

# prueba-linux

Programa de Linux x86_64 de verdad, hecho aquí (2026-12-22): Rust sin
biblioteca de C ni dependencias, con su `_start`, su guion de enlace y las
llamadas al sistema de Linux por su número. Sirve para ver en la máquina real
qué cumple la personalidad de Linux. Lo corre la sección «linux» de
[inicio](inicio.md).

## Qué hace y qué promete

- `construir.sh` lo compila dos veces: fijo en 0x400000 (`PRUEBA-LINUX.ELF`,
  `relocation-model=static`) e independiente de su posición
  (`PRUEBA-LINUX-PIE.ELF`, con `NUVAROK_PRUEBA_LINUX_PIE`).
- `argv[1]` elige la prueba: `basicas`, `arranque`, `carga`, `guion`, `eco`
  (la que recibe el `execve` de `procesos`), `memoria`, `senales`, `procesos`,
  `grupos`, `hilos`, `eventos`, `pty`, `sockets`, `archivos`, `proc`,
  `seguridad`.
- Escribe un renglón `paso: …` antes de cada tramo. Si todo sale, el último
  renglón es `bien` y sale con 0; si no, escribe qué esperaba y qué pasó y
  sale con 1 ([D-035](../decisiones/D-035.md)).
- Toda espera tiene plazo (`poll` antes de leer, `wait4` sin colgar, futex con
  plazo). Las pocas lecturas que se quieren cortadas por una señal tienen un
  hijo que después escribe; el plazo de `inicio` cubre lo demás.
- Espera una distribución con `/bin/prueba-linux`, `/bin/roto` (un ELF roto),
  `/bin/guion` (`#!/bin/prueba-linux guion`), `/tmp` y `PATH=/bin`.

## Se toca libremente
Agregar pruebas y comprobaciones; los textos.

## No tocar sin revisar
- `src/main.rs#global_asm`: ver la zona protegida.

## Dónde tener más cuidado
- Las esperas y lo que se comprueba es el comportamiento de Linux, no el de la
  personalidad: si algo falla se corrige la personalidad.
- En los hijos de `fork` no se vuelve de la función de prueba: salen. En el de
  `vfork` no se corre Rust.
- Un pánico sale con 101 y lo dice.

## Pruebas
Esta pieza es la prueba de [linux](linux.md).
