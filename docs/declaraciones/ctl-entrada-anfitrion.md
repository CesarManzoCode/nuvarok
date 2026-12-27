---
id: ctl-entrada-anfitrion
tipo: declaracion
capa: pieza
codigo: usuario/controladores/entrada/anfitrion
depende_de: [biblioteca, controlador]
decisiones: [D-011, D-017, D-021, D-029, D-031, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-entrada-anfitrion

El puntero absoluto que presta la máquina anfitriona (`anfitrion/raton-vbox` y
`anfitrion/raton-vmware`), como módulo de la familia `entrada`. Los canales los ofrecen
[ctl-buses-vbox](ctl-buses-vbox.md) y [ctl-buses-vmware](ctl-buses-vmware.md).

## Qué hace y qué promete
- Posición absoluta y, si el anfitrión los dice por aquí, botones y rueda.
- Al dormir apaga el puntero del anfitrión; al volver lo activa.

## Dónde tener más cuidado
- El canal va de `buses` a `entrada`: lo que llega se comprueba.

### Lo que falta
- Sin compilar ni probar.

## Se toca libremente
Todo.

## No tocar sin revisar
Sin zonas protegidas.

## Pruebas
Ninguna: no se ha compilado ni probado.
