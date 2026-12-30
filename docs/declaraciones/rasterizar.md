---
id: rasterizar
tipo: declaracion
capa: pieza
codigo: usuario/rasterizar
depende_de: [comun, compresion, cripto]
decisiones: [D-011, D-017, D-029, D-035]
errores: [E-314]
zonas_protegidas: []
---

# rasterizar

## Qué hace y qué promete
Dibuja por programa un documento en hojas de píxeles del tamaño del papel, para
las impresoras que no entienden su formato. `documento::dibujar(datos, tipo,
papel, gris, entregar)` recibe PDF, PostScript, JPEG, PNG o texto, entrega cada
hoja y devuelve lo que no salió como debía. Lo usa [impresion](impresion.md).

- **PDF:** tablas y flujos de referencias (y reconstrucción si están mal),
  cifrado estándar con contraseña vacía (RC4 y AES de 128 bits), filtros,
  letras Type 1, TrueType, CFF, Type 3 y compuestas, imágenes (crudas, JPEG,
  fax), sombreados 1 a 7, patrones, máscaras, anotaciones que se imprimen y
  contenido opcional.
- **PostScript:** intérprete con pilas, diccionarios, archivos con filtros,
  trazados, pintura, letras, imágenes y EPS.
- **JPEG, PNG y fax** (T.4 y T.6); **letras** TrueType, CFF y Type 1; lo que no
  viene incrustado se dibuja con la letra del sistema.
- El documento es dato ajeno: pasos, memoria, hondura, lados, píxeles y
  páginas tienen tope, y ningún error del documento tira el proceso.

- [letras](letras.md) usa de aquí los contornos TrueType y CFF: `fuentes::variacion` (ejes variables),
  `TrueType::contorno_variado` y `lienzo::cobertura` (probado en la máquina real (dicho por César el 2026-12-29)).

## Se toca libremente
Topes, letras de reemplazo y medidas del margen.

## No tocar sin revisar
No tiene zonas protegidas.

## Dónde tener más cuidado
- Sin biblioteca matemática: las funciones están en `numeros`.
- Los diccionarios y listas de PostScript pueden formar ciclos: el intérprete
  los vacía al soltarse.
- Una hoja grande ocupa mucho (A4 a 600 ppp en color, unos 100 MB).

## Lo que falta
- PDF: cifrado AES-256 (revisiones 5 y 6) y por llave pública: se dice que no
  se puede abrir. JBIG2 y JPEG 2000: esa imagen no se dibuja y se avisa. Las
  máscaras suaves son solo de luminosidad y los grupos de transparencia no se
  componen aparte. Faltan los mapas CJK predefinidos y las letras Symbol y
  Dingbats no incrustadas.
- PostScript: `restore` no devuelve la memoria a como estaba; las letras
  compuestas y CID no se dibujan; los patrones salen en gris; `shfill` y las
  imágenes de tipo 3 y 4 no se dibujan (se avisa); un filtro con `Predictor` no
  lo aplica.
- TrueType: la tabla `post` no se lee.
- Sin suavizado de imágenes al reducirlas.

## Pruebas
Ninguna: escrito, sin compilar ni probar (2026-12-27).
