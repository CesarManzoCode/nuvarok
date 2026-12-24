---
id: linux-terminal
tipo: declaracion
capa: personalidad
codigo: usuario/linux/src/terminal
depende_de: [comun, biblioteca, entorno]
decisiones: [D-011, D-016, D-029, D-031, D-035, D-044, D-060]
errores: [E-309]
zonas_protegidas:
  - ruta: usuario/linux/src/terminal/consola.rs#soltar
    huella: ""
    motivo: "Tras soltar no se puede leer ni un mensaje más: las teclas son de quien prestó la terminal."
---

# linux-terminal

## Qué hace y qué promete

Las terminales que ve un programa de Linux.

- `linea.rs` (con `abi.rs`): la disciplina de línea (`termios` y `termios2`,
  canónico y crudo, `VMIN`/`VTIME`, ecos, `IXON`, `ISIG`, `OPOST`, `IUTF8`,
  `EXTPROC`), el control de trabajos, el tamaño, colgar y el archivo del lado
  del programa. Para otras partes: `Terminal::sesion`, `grupo_frente`,
  `numero` (mayor y menor), `controla`, `asignar` y `al_morir_lider` (lo llama
  quien ve morir al líder de la sesión). Quien hace `setsid` suelta
  `Proceso::terminal`.
- La sesión que recibe una terminal en `Proceso::terminal` al nacer la toma
  sola la primera vez que la terminal la necesita.
- `consola.rs`: la terminal de Nuvarok como tty. Tiene número en `/dev/pts`
  (para `ttyname`). Lleva UTF-8 válido, pone la terminal como xterm al empezar
  y la deja limpia al soltarla; traduce teclas, ratón, foco y pegado a los
  bytes de xterm. Las consultas (DSR, DA) las contesta la terminal de Nuvarok,
  no esta parte.
- `pty.rs`: `/dev/ptmx`, `/dev/pts`, modo paquete, `/dev/tty` y `/dev/console`
  (los dos, la terminal de control de quien abre).

- `nuvarok.rs`: `nuvarok [orden…]` desde un programa de Linux ([D-060](../decisiones/D-060.md)). El guion
  escribe en `/dev/nuvarok` y lee el código; la petición va por el canal de
  avisos del trabajo a quien prestó la terminal, si dijo que la atiende. Solo en
  primer plano y en esa misma terminal: dentro de otra (tmux) da error
  (2026-12-24, escrito, sin probar en la máquina real).
- `Terminal::pedir_clave`: pregunta sin eco en nombre de la personalidad y deja
  los ajustes como estaban; lo tecleado antes se tira.

`Ctrl+T` con `ISIG` e `ICANON` no llega al programa: la terminal escribe
`procesos::informe` (`linux-procesos`). En modo crudo es una tecla más.

`TIOCSTI` da `EIO` sin ser root, como un Linux con `legacy_tiocsti` apagado.

## Se toca libremente

Los topes de lo que se guarda y la traducción de teclas.

## No tocar sin revisar

- `consola.rs#soltar`: primero se deja de leer y después se escribe.

## Dónde tener más cuidado

- El candado de la terminal nunca se tiene al llamar al `Lado`, al mandar una
  señal ni al mirar la tabla de procesos; en `consola`, `lectura` se toma antes
  que `escritura`.
- Lo que se le escribe al programa sale de `tomar_salida`: el orden con el eco
  es el de esa cola.

## Pruebas

Ninguna automática: se prueba corriendo programas de Linux.
