---
id: ctl-red-rtl8125
tipo: declaracion
capa: pieza
codigo: usuario/controladores/red/rtl8125
depende_de: [realtek, controlador]
decisiones: [D-011, D-017, D-029, D-035, D-054]
errores: [E-314]
zonas_protegidas: []
---

# ctl-red-rtl8125

## Qué hace y qué promete
8125A, B, BP, CP, D, K, 9151A y 9151AS, 8126A y 8127A, por
[realtek](realtek.md): firmware, secuencia del MAC, ajuste del PHY, tramas
grandes y reparto de la recepción en cuatro colas donde hay vectores MSI-X.

## Se toca libremente
Las tablas por versión, contra la fuente.

## No tocar sin revisar
No tiene zonas protegidas. El camino probado del RTL8111H no está aquí: es el
de [controlador](controlador.md).

## Dónde tener más cuidado
- El vector y la forma de descriptor de cada versión: equivocarlos deja la red
  muda sin error.

## Pruebas
Ninguna automática y nada probado en hardware. Los datos se cotejaron como dice
[I-078](../investigacion/externa/I-078.md).

### Lo que falta
- 8125A, 8126A y 9151AS con una sola cola de recepción.
- El RTL8127ATF (SFP) se rechaza por su nombre; la gestión remota del 8127
  (revisión PCI 0x04) no se atiende.
- El 8125BP queda sin vector de envío: los envíos se recogen al recibir y cada
  segundo.
- El límite de [realtek](realtek.md).
