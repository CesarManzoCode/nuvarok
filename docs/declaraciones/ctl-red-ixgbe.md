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
82598, 82599 (X520), X540, X550 y X552/X553. Identifica, lee la MAC, reconoce el medio (SFP+ por I2C o por el PHY del
82598, QSFP+ del 82599, retemporizador CS4227, cobre por MDIO, PHY por firmware, KR y SGMII por el canal IOSF, placa),
control de flujo, varias colas con MSI-X y RSS, sumas, TSO, VLAN, filtros, tramas grandes, contadores, enlace, despertar
(menos 82598).

## Se toca libremente
Velocidades anunciadas por modelo, moderación de interrupciones.

## No tocar sin revisar
Ninguna zona marcada todavía.

## Dónde tener más cuidado
Semáforos compartidos con el firmware y el otro puerto (`enlace.rs`, `x550.rs`): soltarlos siempre; el MDIO del X553
pide además el testigo del firmware.

## Pruebas
Ninguna: no se ha compilado ni probado en un chip. Los datos de hardware están cotejados según I-077.

## Lo que falta
- X552/X553 10GBASE-T (15ad, 15c8): el PHY externo se gobierna, pero el enlace interno hacia él no se ajusta a la
  velocidad que acuerde. XFI (15b0) y KX4 (15aa): quedan como los dejó la NVM.
- QSFP+ del X553 (15ca, 15cc) y fibra integrada (154f): la fuente no los gobierna; elegir velocidad responde que no se
  puede.
- Retemporizador CS4223 de cuatro puertos (X553 SFP+): NoSoportado, con su aviso.
- El sobrecalentamiento del PHY que gobierna el firmware solo se mira al pedir el enlace.
- Control de flujo: se piden las dos pausas; no hay cómo elegirlo en el rasgo de la familia.
- La lista de módulos solo-Intel de la NVM no tiene forma de saltarse: un módulo rechazado queda sin enlace y se dice.
- DCB, FCoE, IPsec, función física de SR-IOV, EEE: nada.
