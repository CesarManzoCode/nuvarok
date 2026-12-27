---
id: impresion-formatos
tipo: declaracion
capa: pieza
codigo: usuario/impresion-formatos
depende_de: []
decisiones: [D-011, D-017, D-029]
errores: []
zonas_protegidas: []
---

# impresion-formatos

## Qué hace y qué promete
De páginas de píxeles (gris o sRGB, fila por fila) o de texto a los bytes de la
impresora: PWG Raster, Apple Raster, PCL 5e, 5c y XL, PostScript 2 y 3, PDF
mínimo, ESC/P2, ESC/POS (texto, códigos de barras, QR, corte, cajón, imagen),
ZPL II y EPL2. Color a tintas y tramado. No sabe de cables ni de red.
`Codificador` es la entrada común; `Lenguaje` y `Papel` los nombres. Fuentes en
[I-108](../investigacion/externa/I-108.md).

## Se toca libremente
Tramado, tabla de papeles.

## No tocar sin revisar
No tiene zonas protegidas.

## Dónde tener más cuidado
- Cada lenguaje tiene su polaridad de bit: en ZPL 1 es negro, en EPL2 es blanco.
- La salida se vacía entre filas: ningún codificador puede volver atrás en ella
  salvo PDF, que lleva sus desplazamientos.

## Lo que falta
- PostScript 3 no usa Flate: el texto es el del nivel 2.
- ESC/P2 usa las cuatro tintas del modo gráfico; las claras no.
- Los nombres PWG de los rollos no están cotejados con la norma.

## Pruebas
Ninguna: sin probar contra una impresora.
