---
id: leer-mediciones
tipo: declaracion
capa: pieza
codigo: herramientas/leer-mediciones
depende_de: [comun, medicion, inicio]
decisiones: [D-029, D-059, D-065]
errores: [E-453]
zonas_protegidas: []
---

# leer-mediciones

Herramienta **del lado de Arch**, en Rust con `std`: saca lo que grabó la medición de Nuvarok
([medicion](medicion.md), [inicio](inicio.md)), le pone nombre a cada función y lo ordena por peso. No entra a la imagen. La
compila `construir.sh` en `target/herramientas/release/leer-mediciones`; necesita `llvm-addr2line`.

## Qué hace y qué promete
- `sacar <de dónde> <carpeta>`: solo lee. De dónde: el sistema de Nuvarok montado (toma `sistema/mediciones`), una carpeta con
  segmentos o la partición `NUVAROK-PRUEBAS`. Hace una carpeta por sesión (de que se enciende a que se apaga), con la fecha de su
  comienzo, sus `segmentos` y los símbolos de su imagen, así que se puede leer aunque después se construya otra.
- `informe <carpeta>`: en esa sesión, o en cada una de las que tenga dentro, escribe:
  - del escritorio: `cuadros.txt` (en qué se va cada cuadro, qué se pinta, cuánto y por qué se repinta), `fluidez.txt` (cuadros
    tarde y perdidos, qué pasaba, los peores), `respuesta.txt`, `nucleos.txt` (el reparto entre hilos), `programas.txt` (dibujar,
    entregar y abrir), `vueltas.txt` y `configuracion.txt` (lo que regía y los cuadros con cada cambio);
  - `ultimo.txt`: lo último que se anotó, para cuando la máquina se congeló;
  - `resumen.txt` (momentos, ventanas de tiempo, contadores de los servicios), `procesador.txt` (por programa, función, línea y
    pila, con instrucciones por ciclo y fallos de caché, TLB y saltos), `esperas.txt` (dónde se duerme, por motivo),
    `candados.txt`, `usb.txt`, `servicios.txt`, `llamadas.txt`, `linux.txt` y `estadisticas.txt` (el último árbol del núcleo).
- `parada <archivo> [núcleo con símbolos]`: de un `parada-*.caja`, el registro del núcleo (`.registro.txt`), lo último de cada CPU con
  nombres (`.cpus.txt`) y el volcado aparte. Sin decir cuál, usa el núcleo de la última imagen hecha antes.
- `cuadros <sesión> <desde> <hasta>`: los cuadros del escritorio entre esos segundos desde el encendido, uno por renglón.
- `tramo <sesión> <desde> <hasta>`: `procesador.txt` de solo esos segundos, por trozos enteros (60 s como mucho).
- `contador <sesión> <nombre>`: cada valor que anotó un contador de los servicios, con su segundo.
- `comparar <sesión antes> <sesión después>`: lo que cuesta cada cosa cada vez, y el procesador por función y segundo.
- `simbolos <paquete> <completos> <destino>`: lo usa `construir.sh`. Guarda cada programa completo
  con la huella (FNV-1a de sus páginas enteras) del que va en la imagen.

## Se toca libremente
Todo lo que no sea el formato, que vive en `comun::medicion`.

## No tocar sin revisar
Nada.

## Dónde tener más cuidado
- `construir.sh` guarda en `imagen/simbolos-anteriores` los símbolos de las últimas 6 imágenes. Se usan los de la que tenga más
  ejecutables de la sesión y, entre iguales, la última hecha antes de ella: si dos solo difieren en el núcleo y se midió la
  más vieja, las funciones del núcleo pueden salir con otro nombre.
- Lee la versión 2 del formato; las mediciones del 2026-12-23 son de la 1 y sus informes ya están escritos.
- El tiempo de una muestra es el periodo entero: las cuentas chicas de `procesador.txt` son ruido.
- Las cuentas del procesador de una muestra abarcan todo lo que corrió su CPU desde la anterior.
- Del código de un programa de Linux solo se sabe la página, no la función.
- La punta de cada muestra va redondeada a 16 bytes: la línea puede ser la de al lado.
- Los nombres de las operaciones se sacan de las fuentes; una que cambió de número sale con el de ahora.

## Pruebas
2026-12-23: leyó la primera medición de la máquina real (1088 s, 19 trozos, ningún registro perdido). El mismo
día leyó la segunda (739 s, 13 trozos, ningún registro perdido) y `comparar` puso las dos lado a lado.
2026-12-30: leyó la primera medición en uso (dos sesiones, 243 MB, ningún registro perdido); de ella salieron
[E-456](../errores/E-456.md) y [E-457](../errores/E-457.md).
2026-12-30: con `cuadros`, `tramo` y `contador`, sobre la sesión de las 16:38 (444 s, ningún registro perdido), salieron
[E-473](../errores/E-473.md) y [E-474](../errores/E-474.md), y se vio que la causa de [E-467](../errores/E-467.md) era falsa.
