---
id: comun-superio
tipo: declaracion
capa: pieza
codigo: usuario/controladores-comun/superio
depende_de: [controlador, biblioteca]
decisiones: [D-011, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# comun-superio

Lo común de los Super I/O: hallarlos, conceder sus puertos y el controlador que comparten sus tres módulos. Fuentes en [I-117](../investigacion/externa/I-117.md).

## Qué hace y qué promete
- `buscar` (para el servicio): entra en 0x2E y 0x4E con la secuencia de cada fabricante, lee el
  identificador y la base del monitor, sale y devuelve un hallazgo por chip con la concesión de
  esos puertos y de ninguno más.
- No toca puertos que el firmware declare en `OperationRegion SystemIO`: si el monitor cae en una
  región suya, no se concede y el módulo dice por qué.
- `monitor`: partes, lecturas, mandos de ventilador, vigilante, rescate y reposición al despertar.

## Se toca libremente
Textos.

## No tocar sin revisar
Que la búsqueda se haga desde un solo hilo y que no se concedan más puertos.

## Dónde tener más cuidado
Las secuencias de entrada y salida: un Super I/O dejado abierto responde a lo que le escriban.

## Pruebas
Ninguna: sin compilar ni probar en hardware.

## Lo que falta
- Nadie llama `buscar` todavía: hasta que el servicio publique los hallazgos, los tres módulos no arrancan.
- Las regiones cuya base calcula el AML al ejecutar no se ven.
