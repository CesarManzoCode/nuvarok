---
id: letras
tipo: declaracion
capa: pieza
codigo: usuario/letras
depende_de: [comun, dibujo, rasterizar, compresion, archivos-cliente]
decisiones: [D-011, D-029, D-063]
errores: [E-451]
zonas_protegidas: []
---

# letras

## Qué hace y qué promete
Letras e imágenes para el escritorio y los programas (probado en la máquina real (dicho por César el 2026-12-29)).

- Letras TrueType, CFF y colecciones: peso variable, ligaduras e interletraje, emoji en color, y negrita y cursiva hechas
  cuando la familia no las trae. La familia `puntos` es la 8×16 de siempre y es la de fábrica.
- Se buscan en `/sistema/letras` y en la carpeta de letras de la persona. Las que trae Nuvarok y sus licencias salen de la
  máquina que construye la imagen, en `\NUVAROK\LETRAS.PAQ`; `sistema` las copia a `/sistema/letras` en un hilo aparte.
- Imágenes PNG y APNG, JPEG, GIF, WebP, BMP y SVG; las animadas, cuadro por cuadro.
- Las tablas de cada letra (caracteres, ligaduras e interletraje) se preparan una vez y los textos formados se guardan
  ([E-451](../errores/E-451.md); probado en la máquina real (dicho por César el 2026-12-29)).
- Topes: 16 MB de glifos dibujados, imágenes de hasta 16384 puntos por lado y 32 millones en total, y animaciones de hasta
  1024 cuadros.

## Se toca libremente
Topes y familias que trae la imagen.

## No tocar sin revisar
No tiene zonas protegidas.

## Dónde tener más cuidado
- La primera vez que se usa una letra se lee del disco: `elegir`, `familias` y `revisar` van fuera del cuadro.
- Las letras y las imágenes son datos ajenos: toda medida se comprueba antes de reservar o leer.
- Arrancando de la USB, las letras copiadas ocupan unos 22 MB de memoria.

## Lo que falta
- Letras: CFF2, COLR v1, otras paletas de color, colocación de marcas, texto de derecha a izquierda y escrituras complejas.
- SVG: recortes, máscaras, patrones, filtros e imágenes dentro; su texto sale con la letra de puntos.
- Imágenes: orientación EXIF, perfiles de color, TIFF y AVIF.
- Probar cada formato con archivos reales; WebP es el más delicado.

## Pruebas
Ninguna.
