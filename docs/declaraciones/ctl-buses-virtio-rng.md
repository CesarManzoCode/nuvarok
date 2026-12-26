---
id: ctl-buses-virtio-rng
tipo: declaracion
capa: pieza
codigo: usuario/controladores/buses/virtio-rng/
depende_de: [biblioteca, controlador, comun-virtio]
decisiones: [D-011, D-021, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-buses-virtio-rng

## Qué hace y qué promete
La fuente de entropía virtio (virtio 1.3, 5.4): pide 64 bytes al arrancar, al despertar y cada minuto, y los mezcla en el generador del núcleo (`AzarAgregar`). Fuentes: [I-084](../investigacion/externa/I-084.md).

## Se toca libremente
La cantidad y la frecuencia.

## No tocar sin revisar
- Los bytes se borran de la memoria del aparato y de la pila después de usarlos.

## Lo que falta
Nada de la especificación.

## Pruebas
Ninguna: hace falta un anfitrión virtio.
