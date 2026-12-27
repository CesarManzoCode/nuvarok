---
id: ctl-plataforma-msi-ec
tipo: declaracion
capa: pieza
codigo: usuario/controladores/plataforma/msi-ec
depende_de: [controlador, plataforma, marcas]
decisiones: [D-011, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-plataforma-msi-ec

## Qué hace y qué promete
MSI por su controlador embebido: modo de energía, límite de carga, cámara, intercambio de la tecla Windows, ventiladores a tope, luz del teclado, temperaturas y giros. Fuentes en [I-116](../investigacion/externa/I-116.md).

## Se toca libremente
Textos.

## No tocar sin revisar
Los identificadores, registros, números de función y bits: son del hardware o del firmware y están cotejados en I-116.

## Dónde tener más cuidado
Solo se escribe en las versiones de firmware del controlador que están en la tabla (21 modelos, 182 versiones): en otra, una escritura puede apagar un ventilador.

## Pruebas
Ninguna: sin compilar ni probar en hardware (2026-12-27).

## Lo que falta
- Las versiones de firmware que no están en la tabla.
- Curvas de ventilador.
