---
id: comun-rutas
tipo: declaracion
capa: pieza
codigo: usuario/controladores-comun/rutas
depende_de: [comun]
decisiones: [D-017, D-029, D-031]
errores: []
zonas_protegidas: []
---

# comun-rutas

La tabla de nodos para los sistemas de archivos que se piden por ruta y no por nodo (las
carpetas compartidas de VirtualBox y de VMware).

## Qué hace y qué promete
- Da a cada ruta un nodo que no cambia mientras el sistema esté montado, y sigue los
  renombrados y los borrados.
- Rechaza nombres con los caracteres que el anfitrión usa de separador y rutas de más de
  4096 bytes.

## Dónde tener más cuidado
- Los cambios hechos del otro lado no se ven en la tabla: una ruta que ya no está falla al
  pedirla.

### Lo que falta
- La tabla no suelta nodos mientras el sistema está montado.
- Sin compilar ni probar.

## Se toca libremente
Todo.

## No tocar sin revisar
Sin zonas protegidas.

## Pruebas
Ninguna: no se ha compilado ni probado.
