---
id: ctl-entrada-hv-raton
tipo: declaracion
capa: pieza
codigo: usuario/controladores/entrada/hv-raton
depende_de: [biblioteca, controlador, hid]
decisiones: [D-011, D-017, D-021, D-029, D-031, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-entrada-hv-raton

El puntero sintético de Hyper-V: un aparato HID sobre un canal de VMBus, como módulo de la
familia `entrada`. Investigación: [I-084](../investigacion/externa/I-084.md).

## Qué hace y qué promete
- Toma el descriptor de informes que manda el anfitrión y deja que `hid` interprete todo.
- Al dormir cierra el canal; al volver lo abre y negocia de nuevo.

## Dónde tener más cuidado
- Los largos de la información inicial los dice el anfitrión: se comprueban.

### Lo que falta
- Sin compilar ni probar.

## Se toca libremente
Todo.

## No tocar sin revisar
Sin zonas protegidas.

## Pruebas
Ninguna: no se ha compilado ni probado.
