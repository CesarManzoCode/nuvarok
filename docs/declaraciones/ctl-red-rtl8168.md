---
id: ctl-red-rtl8168
tipo: declaracion
capa: pieza
codigo: usuario/controladores/red/rtl8168
depende_de: [realtek, controlador]
decisiones: [D-011, D-017, D-029, D-035, D-054]
errores: [E-314]
zonas_protegidas: []
---

# ctl-red-rtl8168

## Qué hace y qué promete
Todas las versiones 8169, 8110, 8168, 8111 y 810x. El RTL8111H (`10ec:8168`,
XID 540 y 541) sigue por su camino propio y probado; las demás van por
[realtek](realtek.md), con su secuencia del MAC, su ajuste del PHY y su firmware.
Sin el archivo de firmware arranca y lo avisa en el diario.

## Se toca libremente
Las secuencias de versiones distintas de la de César, contra la fuente.

## No tocar sin revisar
No tiene zonas protegidas. El camino probado del RTL8111H no está aquí: es el
de [controlador](controlador.md).

## Dónde tener más cuidado
- `main.rs` decide qué camino toma cada chip: un cambio ahí puede mover al
  RTL8111H.

## Pruebas
Ninguna automática y nada probado en hardware. Los datos se cotejaron como dice
[I-078](../investigacion/externa/I-078.md).

### Lo que falta
- El RTL8116AF (fibra SFP) se rechaza por su nombre.
- El RTL8111H, por su camino propio, sin descargas ni tramas grandes.
- El límite de [realtek](realtek.md).
