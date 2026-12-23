---
id: entorno
tipo: declaracion
capa: pieza
codigo: usuario/entorno
depende_de: [comun, biblioteca]
decisiones: [D-029, D-035]
errores: []
zonas_protegidas: []
---

# entorno

## Qué hace y qué promete
Lo que comparten las piezas propias del sistema: los contratos de cada servicio
están aquí y en un solo lugar (números de orden, cuerpos y nombres de canal), y
el servicio y quien lo usa los toman de este crate.

- `codec`: enteros y trozos con su largo.
- `llamar`: el cliente general; un fallo trae el texto completo (D-035).
- `servidor`: el servicio general, de un solo hilo, con `CONECTAR`.
- `sesion`: lo que recibe todo programa de una sesión.
- `ancla`, `configuracion`, `sistema`, `ventanas`, `linux`, `distribuciones`:
  contrato y cliente de cada uno.
- `terminal`: el canal entre una terminal y su programa (texto con secuencias de
  xterm hacia la terminal; teclas, tamaño, ratón, foco, pegado y respuestas
  hacia el programa, los últimos solo si los pidió).

## Se toca libremente
Ayudas de los clientes.

## No tocar sin revisar
Los números y cuerpos de las órdenes: se agregan al final, no se cambian.

## Dónde tener más cuidado
Una petición espera su respuesta: dos servicios que se llamen uno al otro a la
vez se quedan esperando hasta que venza el plazo.

## Pruebas
Las de cada servicio que usa sus contratos.
