---
id: ctl-red-i40e
tipo: declaracion
capa: pieza
codigo: usuario/controladores/red/i40e
depende_de: [controlador, intel-ethernet]
decisiones: [D-011, D-035]
errores: []
zonas_protegidas: []
---

# ctl-red-i40e

## Qué hace y qué promete
X710, XL710, XXV710 y X722. Reinicio de la función y global, cola de administración y versión de la interfaz (1.x),
memoria de contextos (HMC) paginada, VSI, filtros de MAC y VLAN, promiscuo, RSS (registros; por órdenes en X722), sumas, TSO,
tramas grandes, hasta 4 pares de colas, contadores de puerto, avisos de enlace y módulo, elegir velocidades anunciadas.

## Se toca libremente
Moderación de interrupciones, máximo de filtros de grupo (64).

## No tocar sin revisar
Ninguna zona marcada todavía.

## Dónde tener más cuidado
`hmc.rs`: el chip escribe en esa memoria; hay que retirar el descriptor de segmento antes de soltarla (`parar`).

## Pruebas
Ninguna: no se ha compilado ni probado en un chip. Los datos de hardware están cotejados según I-077.

## Lo que falta
- Despertar al equipo: `despertar_con` responde NoSoportado.
- Velocidad fija sin autonegociar: NoSoportado.
- El agente LLDP del firmware sigue activo y se queda con las tramas LLDP.
- DCB, SR-IOV como función física, FEC a elección, actualizar la NVM, diagnóstico del módulo: nada.
- Firmware con interfaz distinta de 1.x: el módulo falla al identificar y lo dice.
