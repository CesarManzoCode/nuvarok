---
id: realtek-wifi
tipo: declaracion
capa: pieza
codigo: usuario/controladores-comun/realtek-wifi
depende_de: [biblioteca, controlador]
decisiones: [D-011, D-017, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# realtek-wifi

Lo que comparten los módulos de wifi Realtek: el camino al chip separado de lo que
depende del chip. Investigación: [I-094](../investigacion/externa/I-094.md).

## Qué hace y qué promete
- `Camino` (leer y escribir registros) y `Regs` sobre él, con esperas con plazo. Un fallo
  de bus queda guardado y sale en `comprobar`, así las secuencias largas no se cortan a
  la mitad sin decirlo.
- Las tres vías: PCIe (`pcie::Mmio`), USB (`usb::Usb`: registros por peticiones de
  control, envío y recepción por puntos bulk) y SDIO (`sdio::Sdio`).
- Secuencias de encendido (`secuencia`), tablas por condición (`datos`) y descripción de
  tramas (`trama`).

## Se toca libremente
Todo.

## No tocar sin revisar
Sin zonas protegidas.

## Dónde tener más cuidado
Los anchos y direcciones de las peticiones USB y de las ventanas SDIO: un error aquí se ve
como un chip que contesta basura.

## Pruebas
Ninguna todavía: sin compilar ni probar en hardware.
