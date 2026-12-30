---
id: aspecto
tipo: declaracion
capa: pieza
codigo: usuario/aspecto
depende_de: [comun, biblioteca, entorno, dibujo, letras, archivos-cliente, usuarios]
decisiones: [D-019, D-029, D-063]
errores: []
zonas_protegidas: []
---

# aspecto

## Qué hace y qué promete
Cómo se ve cualquier cosa del escritorio y de los programas ([D-063](../decisiones/D-063.md)): de lo escrito en la configuración
a píxeles (2026-12-29, escrito, sin probar en la máquina real).

- `Caja`: fondo, borde, esquinas, sombra, letra, márgenes, medidas, desenfoque, transición, animación y forma del puntero de un
  objeto y de cada uno de sus estados. Sus claves están en `CLAVES` y son las mismas de `esquema/caja.rs`.
- `Recursos`: letras, imágenes, curvas y fotogramas ya abiertos, con tope de memoria, y los problemas que se vieron al leerlos.
- `Animador`: transiciones entre estados, fotogramas e imágenes animadas; da solo los rectángulos que cambiaron, y quieto no
  pide cuadros.
- `arbol`: partes dentro de partes que se miden, se colocan, se pintan y dicen qué hay bajo el puntero. Lo usan barras,
  paneles, avisos, bloqueo y widgets.

## Se toca libremente
Formatos de los valores y claves nuevas, junto con las del esquema.

## No tocar sin revisar
No tiene zonas protegidas.

## Dónde tener más cuidado
- Una clave de caja va en dos lugares: `CLAVES` y `esquema/caja.rs`.
- Abrir una letra o una imagen lee del disco la primera vez que se usa.
- Dos cajas con la misma firma se toman por iguales: lo que cambie cómo se ven tiene que entrar en ella.

## Lo que falta
- Un SVG se dibuja a su tamaño y se escala como imagen.
- Probarlo en la máquina real.

## Pruebas
Ninguna.
