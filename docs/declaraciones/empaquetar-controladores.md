---
id: empaquetar-controladores
tipo: declaracion
capa: pieza
codigo: herramientas/empaquetar-controladores
depende_de: [comun, controlador]
decisiones: [D-029, D-035, D-038, D-061]
errores: []
zonas_protegidas: []
---

# empaquetar-controladores

Herramienta **del lado de Arch**: `construir.sh` la compila y la corre. No entra a la
imagen. Arma los paquetes que lee el [catálogo](catalogo.md).

## Qué hace y qué promete
```
empaquetar-controladores --modulos <carpeta> --firmware <carpeta> --salida <carpeta>
    [--arranque <familia>,…] [--modulos-arranque <módulo>,…] [--tope <bytes>]
```
- Toma todos los archivos `ctl-*`, lee su ficha y los comprime con `zstd`.
- Del firmware solo entra lo que algún módulo declara (con comodines `*` y `?`). El que
  ya viene comprimido va tal cual. Varios nombres del mismo archivo lo guardan una vez.
- El que falte se avisa, queda anotado en el índice y no detiene nada.
- Se detiene, sin armar nada, si un módulo no tiene ficha, se llama distinto que su
  archivo, no tiene reglas o es de otra construcción que los demás.
- `CONTROLADORES.PAQ` lleva todo; lo que pase de lo que admite un archivo de FAT32 sigue
  en `.P01`, `.P02`… `ARRANQUE.PAQ` lleva las familias de `--arranque` y el índice
  completo: hoy `almacenamiento` y `buses`. `--modulos-arranque` agrega ahí módulos
  sueltos sin su firmware (la gráfica recibe el suyo por el mensaje inicial de
  [video](video.md)); nombrar uno que no existe detiene la construcción.
- La forma de los paquetes: `usuario/paquete-controladores/src/indice.rs`.

## Se toca libremente
El nivel de compresión y los textos.

## No tocar sin revisar
La forma de los paquetes: la comparte con el catálogo.

## Dónde tener más cuidado
Hace falta el programa `zstd`. La ventana no debe pasar de lo que admite
[paquetes](paquetes.md).

### Lo que falta
Las licencias del firmware no se copian a la imagen.

## Pruebas
Ninguna propia: corre en cada construcción, y `inicio` lee lo que arma.
