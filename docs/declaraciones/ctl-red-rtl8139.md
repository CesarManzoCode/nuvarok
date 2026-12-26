---
id: ctl-red-rtl8139
tipo: declaracion
capa: pieza
codigo: usuario/controladores/red/rtl8139
depende_de: [realtek, controlador, biblioteca]
decisiones: [D-011, D-017, D-029, D-035, D-054]
errores: [E-314]
zonas_protegidas: []
---

# ctl-red-rtl8139

## Qué hace y qué promete
8139, 8139A, B, C, D, 8100, 8101 y 8130 en su modo original, y el 8139C+ con
anillos de descriptores (sumas, envío grande IPv4, VLAN, MTU hasta 4078,
contadores). Enlace por los registros MII, filtros, despertar por red,
suspensión, detección de cuelgue y reinicio. Una versión desconocida se rechaza
con su `TxConfig`.

## Se toca libremente
Textos, medidas y plazos.

## No tocar sin revisar
No tiene zonas protegidas. El camino probado del RTL8111H no está aquí: es el
de [controlador](controlador.md).

## Dónde tener más cuidado
- En los chips anteriores al 8139B, los bits 0 y 1 de `Config1` apagan el chip;
  desde el 8139B el bit 0 es la gestión de energía.

## Pruebas
Ninguna automática y nada probado en hardware. Los datos se cotejaron como dice
[I-078](../investigacion/externa/I-078.md).

### Lo que falta
- Modo original: sin VLAN, envío grande ni suma de recepción; MTU 1500.
- El DMA es de 32 bits: con memoria por encima de 4 GiB falla al arrancar, porque
  el núcleo no ofrece pedir memoria contigua baja.
- El 8129 (PHY externo) no está.
