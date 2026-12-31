---
id: linux-senales
tipo: declaracion
capa: personalidad
codigo: usuario/linux/src/senales.rs, usuario/linux/src/senales/, usuario/linux/src/procesos/ptrace.rs
depende_de: [biblioteca, comun]
decisiones: [D-016, D-031, D-044]
errores: [E-308, E-315, E-317, E-484]
zonas_protegidas:
  - ruta: usuario/linux/src/senales/entrega.rs#Vectorial
    huella: ""
    motivo: un área XSAVE mal saneada es un #GP en la personalidad y tumba la sesión
  - ruta: usuario/linux/src/senales/entrega.rs#reponer_marco
    huella: ""
    motivo: todo lo que lee lo escribe el programa
  - ruta: usuario/linux/src/procesos/ptrace.rs#detener
    huella: ""
    motivo: es lo que hace seguro que otro hilo toque el estado del seguido
---

# linux-senales

## Qué hace y qué promete
Señales, relojes que las mandan y `ptrace` de `linux.elf`, con el ABI de x86_64 de Linux.

- Mandar (hilo, proceso, grupo, todos): ignoradas, tapadas, paradas y `SIGCONT`, normales una vez, de tiempo real en cola con `RLIMIT_SIGPENDING` (tope 65536), permisos de `kill` y del dominio de Landlock de quien manda ([E-308](../errores/E-308.md); 2026-12-23, escrito, sin probar en la máquina real).
- Entregar: `rt_sigframe` con `ucontext`, `siginfo` y estado vectorial en la forma XSAVE; pila alterna; repetición de llamadas; acciones predeterminadas; paradas de grupo con aviso al padre. Sin volcado de memoria: el estado de `wait4` no lleva el bit 0x80.
- `execve` y `CLONE_CLEAR_SIGHAND` dejan todo en lo predeterminado, sin banderas ni máscara, salvo lo ignorado ([E-315](../errores/E-315.md); 2026-12-24, escrito, sin probar en la máquina real).
- Un marco falso de `rt_sigreturn` da `SIGSEGV`.
- `alarm`, `setitimer`, `timer_create`: un temporizador del núcleo observado por el reactor. El tiempo de procesador se vuelve a mirar, como poco cada 4 ms; un reloj periódico no despierta más de una vez cada 50 µs y cuenta desbordes.
- `ptrace` entero en la personalidad: el seguido se para él mismo y quien lo sigue toca sus registros con el candado de `depuracion`. Con las restricciones de Yama ([linux-procesos](linux-procesos.md), [E-317](../errores/E-317.md)).

Lo que las demás partes tienen que llamar:
- `bucle`: `senales::antes_de_volver` (si `mirar` y tras cada `REINICIAR*`), `senales::excepcion`, `ptrace::entrada_llamada` antes de atender y `ptrace::opciones_huesped` al entrar.
- `nacer`: `ptrace::preparar_hijo` (para todo hilo nuevo, antes de arrancar), `hijo_nacido`, `vfork_hecho`.
- `carga`: `senales::al_ejecutar`, `ptrace::al_ejecutar`, `senales::tamano_marco` (auxv).
- `fin`: `ptrace::evento_salida`, `ptrace::al_morir_hilo`, y en `wait4`/`waitid` `ptrace::recoger` y `hay_trazados` antes de mirar a los hijos.
- `memoria`: un fallo que sea `SIGBUS` llega a `excepcion` con `motivo_fallo::PAGINADOR`. La excepción 18 (memoria dañada) es `SIGBUS` con `BUS_OBJERR`.
- `seccomp`: `ptrace::seccomp` y `senales::forzar`.

## Se toca libremente
Los números de `si_code`, los límites internos y lo que responden las peticiones de `ptrace` una a una.

## No tocar sin revisar
- `Vectorial`: todo lo que se carga con `xrstor` pasa por `cargar` (componentes dentro de XCR0, cabecera en cero, MXCSR con su máscara). PKRU no se repone nunca.
- `reponer_marco`: comprueba selectores, direcciones y cabecera antes de cambiar nada.
- `detener`: para salir de la parada hay que tomar `depuracion`; `con_parado` accede a `propio` solo con ese candado.

## Dónde tener más cuidado
- `antes_de_volver` distingue una llamada recién hecha porque `rcx == rip`: el bucle pone `rcx` y `r11` como `syscall` antes de atender, no después.
- Máscara prestada (`con_mascara`): pone `mirar`, así `antes_de_volver` la repone aunque no haya señal.
- Orden de candados: `situacion` y luego `senales_internas`; nunca otros dos de estas partes a la vez.

## Pruebas
Ninguna automática todavía.
