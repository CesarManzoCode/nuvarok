---
id: aspecto
tipo: declaracion
capa: pieza
codigo: usuario/aspecto
depende_de: [comun, biblioteca, entorno, dibujo, letras, archivos-cliente, usuarios]
decisiones: [D-019, D-029, D-063]
errores: [E-450]
zonas_protegidas: []
---

# aspecto

## Qué hace y qué promete
Cómo se ve cualquier cosa del escritorio y de los programas ([D-063](../decisiones/D-063.md)): de lo escrito en la configuración
a píxeles (probado en la máquina real (dicho por César el 2026-12-29)).

- `Caja`: fondo, borde, esquinas, sombra, letra, márgenes, medidas, desenfoque, transición, animación y forma del puntero de un
  objeto y de cada uno de sus estados. Sus claves están en `CLAVES` y son las mismas de `esquema/caja.rs`.
- `Recursos`: letras, imágenes, curvas y fotogramas ya abiertos, con tope de memoria, y los problemas que se vieron al leerlos.
- `Animador`: transiciones entre estados, fotogramas e imágenes animadas; da solo los rectángulos que cambiaron, y quieto no
  pide cuadros.
- Se guardan las cajas ya resueltas (por el sello de `Ajustes`, la escala, el objeto y sus estados), los textos repartidos en
  renglones, sus máscaras y las sombras ([E-451](../errores/E-451.md); probado en la máquina real (dicho por César el 2026-12-29)).
- `arbol`: partes dentro de partes que se miden, se colocan, se pintan y dicen qué hay bajo el puntero. Lo usan barras,
  paneles, avisos, bloqueo y widgets.

Si el relleno y el contenido no caben juntos, cede el relleno (`arbol::ceder`, [E-450](../errores/E-450.md)): a lo alto entero, a
lo ancho lo que mide una letra.

## Se toca libremente
Formatos de los valores y claves nuevas, junto con las del esquema.

## No tocar sin revisar
No tiene zonas protegidas.

## Dónde tener más cuidado
- Una clave de caja va en dos lugares: `CLAVES` y `esquema/caja.rs`.
- Abrir una letra o una imagen lee del disco la primera vez que se usa.
- Lo guardado se olvida en `Recursos::cargar` y al llegar letras nuevas: lo que dependa de otra cosa tiene que ir en su clave.
- Dos cajas con la misma firma se toman por iguales: lo que cambie cómo se ven tiene que entrar en ella.

## Lo que falta
- Un SVG se dibuja a su tamaño y se escala como imagen.
- Probarlo en la máquina real.

## Pruebas
Ninguna.
