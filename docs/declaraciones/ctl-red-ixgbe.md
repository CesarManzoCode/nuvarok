---
id: ctl-red-ixgbe
tipo: declaracion
capa: pieza
codigo: usuario/controladores/red/ixgbe
depende_de: [controlador, intel-ethernet]
decisiones: [D-011, D-035]
errores: []
zonas_protegidas: []
---

# ctl-red-ixgbe

## Qué hace y qué promete
82598, 82599 (X520), X540, X550 y X552/X553. Identifica, lee la MAC, reconoce el medio (SFP+ por I2C en 82599 con las
secuencias de la NVM, cobre por MDIO, placa), varias colas con MSI-X y RSS, sumas, TSO, VLAN, filtros, tramas grandes,
contadores, enlace, despertar (menos 82598).

## Se toca libremente
Velocidades anunciadas por modelo, moderación de interrupciones.

## No tocar sin revisar
Ninguna zona marcada todavía.

## Dónde tener más cuidado
Semáforos compartidos con el firmware y el otro puerto (`enlace.rs`): soltarlos siempre.

## Pruebas
Ninguna: no se ha compilado ni probado en un chip. Los datos de hardware están cotejados según I-077.

## Lo que falta
- SFP+ de los X552/X553 (15ac, 15c4, 15ca, 15cc, 15ce) y del 82598: no se programan; el diario avisa y el enlace queda como
  lo dejó la NVM.
- QSFP+ (1558) y fibra integrada (154f): sin gestionar el módulo; elegir velocidad responde que no se puede.
- SGMII y PHY gobernado por firmware (15c6, 15c7, 15e4, 15e5) y PHY interno de X552 10GBASE-T/KR: sin configurar.
- La lista de módulos solo-Intel de la NVM no tiene forma de saltarse: un módulo rechazado queda sin enlace y se dice.
- Control de flujo, DCB, FCoE, IPsec, función física de SR-IOV, EEE: nada.
