---
id: ctl-modem-usb-qmi
tipo: declaracion
capa: pieza
codigo: usuario/controladores/modem/usb-qmi
depende_de: [controlador, biblioteca, modem]
decisiones: [D-011, D-031]
errores: []
zonas_protegidas:
  - ruta: usuario/controladores/modem/usb-qmi/src/main.rs
    huella: ""
    motivo: "La tabla de aparatos dice qué interfaz de cada uno es QMI: tomar otra le quita su controlador a un puerto serie o de diagnóstico."
---

# ctl-modem-usb-qmi

## Qué hace y qué promete
Módems USB con QMI: por fabricante, producto e interfaz. Control encapsulado, `SET DTR`
donde se pide, y datos IP desnudos o QMAP. Lo común, en `controladores-comun/modem-usb`
([modem](modem.md)). Fuentes en [I-106](../investigacion/externa/I-106.md).

## Se toca libremente
Mensajes y textos.

## No tocar sin revisar
La tabla de aparatos.

## Dónde tener más cuidado
Los bloques QMAP traen largos del aparato.

## Lo que falta
- Que no se ha compilado ni probado.
- Los antiguos que solo dan tramas 802.3.

## Pruebas
No tiene.
