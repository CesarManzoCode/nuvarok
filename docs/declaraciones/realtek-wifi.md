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
  control, envío y recepción por hasta siete puntos bulk de salida, con recogida de los
  envíos terminados) y SDIO (`sdio::Sdio`).
- Secuencias de encendido (`secuencia`), tablas por condición (`datos`) y descripción de
  tramas (`trama`).
- El núcleo de la calibración I/Q del envío y la recepción (`iqk`) de los chips que la
  hacen por la banda base 802.11n: guardar y reponer lo que toca, juzgar las medidas,
  elegir entre repeticiones y escribir la corrección. Lo usan
  [realtek-wifi-n](realtek-wifi-n.md) y, en los 8723D y 8703B,
  [ctl-wifi-realtek-ac](ctl-wifi-realtek-ac.md).

## Se toca libremente
Todo.

## No tocar sin revisar
Sin zonas protegidas.

## Dónde tener más cuidado
Los anchos y direcciones de las peticiones USB y de las ventanas SDIO: un error aquí se ve
como un chip que contesta basura.

## Pruebas
Ninguna todavía: sin compilar ni probar en hardware.
