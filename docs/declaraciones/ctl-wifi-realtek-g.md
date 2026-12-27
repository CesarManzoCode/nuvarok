---
id: ctl-wifi-realtek-g
tipo: declaracion
capa: pieza
codigo: usuario/controladores/wifi/realtek-g
depende_de: [controlador, biblioteca]
decisiones: [D-011, D-017, D-029, D-035, D-054]
errores: [E-314]
zonas_protegidas: []
---

# ctl-wifi-realtek-g

## Qué hace y qué promete
Los 802.11b/g de Realtek: 8180 y 8185 por PCI y CardBus, 8187 y 8187B por USB,
con las radios RTL8225 (y z2), SA2400, MAX2820 y GRF5101. Estación y monitor
con inyección; el cifrado y la elección de tasas son del servicio.

## Se toca libremente
Medidas de los anillos, número de lecturas y plazos.

## No tocar sin revisar
No tiene zonas protegidas. `tablas.rs` es generado por
`herramientas/extraer_tablas.py`.

## Dónde tener más cuidado
- El orden del encendido y de cada radio es el del chip, con sus esperas.
- La memoria de fábrica y lo recibido son datos sin confiar.
- El 8187B reparte sus registros en páginas.

## Pruebas
Ninguna automática, nunca compilado y nada probado en hardware. Datos según
[I-095](../investigacion/externa/I-095.md).

### Lo que falta
- 8187SE (10ec:8199): se toma y se rechaza.
- Radios de Intersil, RFMD y RTL8255: se rechazan al identificar.
- Punto de acceso y ad hoc (`PuntoAcceso` contesta `NoSoportado`); una sola
  interfaz además de la de monitor.
- Ahorro de energía del chip, `fijar_potencia`, `fijar_region`, el interruptor
  de la radio y las luces.
- Potencia máxima fija y sin límites por región.
- La señal del 8180 y la de SA2400, MAX2820 y GRF5101 son aproximadas.
- El 8187 solo cuenta reintentos en total: los de cada trama son una media.
