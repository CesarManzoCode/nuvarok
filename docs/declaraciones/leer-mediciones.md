---
id: leer-mediciones
tipo: declaracion
capa: pieza
codigo: herramientas/leer-mediciones
depende_de: [comun, medicion, inicio]
decisiones: [D-029, D-059]
errores: []
zonas_protegidas: []
---

# leer-mediciones

Herramienta **del lado de Arch**, en Rust con `std`: saca de la memoria USB lo que grabó la opción de
arranque `medir` ([medicion](medicion.md), [inicio](inicio.md)), le pone nombre a cada función y lo
ordena por peso. No entra a la imagen. La compila `construir.sh` en
`target/herramientas/release/leer-mediciones`; necesita `llvm-addr2line`.

## Qué hace y qué promete
- `sacar <partición NUVAROK-PRUEBAS> <carpeta>`: solo lee la partición. Deja en la carpeta
  `medicion.bin` y los símbolos de la imagen medida, así que se puede leer aunque después se construya
  otra. **Se corre antes de volver a construir**: `construir.sh` rehace `imagen/simbolos`.
- `informe <carpeta>`: escribe en la carpeta `resumen.txt` (momentos, ventanas de tiempo, contadores de los servicios),
  `procesador.txt` (por programa, función, línea y pila, con instrucciones por ciclo y fallos de caché,
  TLB y saltos), `esperas.txt` (dónde se duerme, por motivo), `candados.txt`, `usb.txt` (órdenes por
  tamaño, seguidas, repetidas y por tramo), `servicios.txt`, `llamadas.txt` (llamadas al núcleo, fallos de página,
  interrupciones), `linux.txt`, `escritorio.txt` (cuadros y cuánto tarda en verse cada programa) y
  `estadisticas.txt` (el último árbol del núcleo).
- `comparar <antes> <después>`: lo que cuesta cada cosa cada vez, y el procesador por función y segundo.
- `simbolos <paquete> <completos> <destino>`: lo usa `construir.sh`. Guarda cada programa completo
  con la huella (FNV-1a de sus páginas enteras) del que va en la imagen.

## Se toca libremente
Todo lo que no sea el formato, que vive en `comun::medicion`.

## No tocar sin revisar
Nada.

## Dónde tener más cuidado
- El tiempo de una muestra es el periodo entero: las cuentas chicas de `procesador.txt` son ruido.
- Las cuentas del procesador de una muestra abarcan todo lo que corrió su CPU desde la anterior.
- Del código de un programa de Linux solo se sabe la página, no la función.
- La punta de cada muestra va redondeada a 16 bytes: la línea puede ser la de al lado.
- Los nombres de las operaciones se sacan de las fuentes; una que cambió de número sale con el de ahora.

## Pruebas
2026-12-23: leyó la primera medición de la máquina real (1088 s, 19 trozos, ningún registro perdido). El mismo
día leyó la segunda (739 s, 13 trozos, ningún registro perdido) y `comparar` puso las dos lado a lado.
