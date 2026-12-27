---
id: ctl-modem-usb-mbim
tipo: declaracion
capa: pieza
codigo: usuario/controladores/modem/usb-mbim
depende_de: [controlador, biblioteca, modem]
decisiones: [D-011, D-031]
errores: []
zonas_protegidas: []
---

# ctl-modem-usb-mbim

## Qué hace y qué promete
Módems USB con la clase MBIM (`02/0e/00`) o NCM que la ofrece como alternativa
(`02/0d/00`, con menos preferencia). Si MBIM solo está en otra configuración del aparato,
se cambia a ella. Control por órdenes encapsuladas y datos en bloques
NTB; lo común está en `controladores-comun/modem-usb` ([modem](modem.md)). Fuentes en
[I-106](../investigacion/externa/I-106.md).

## Se toca libremente
Mensajes y textos.

## No tocar sin revisar
Nada señalado.

## Dónde tener más cuidado
Los bloques NTB traen desplazamientos del aparato: se comprueban todos.

## Lo que falta
- Que no se ha compilado ni probado.
- El cambio de configuración no llega a hacerse si el controlador de red NCM toma antes
  la interfaz `02/0d`: el módem queda como red NCM.

## Pruebas
No tiene.
