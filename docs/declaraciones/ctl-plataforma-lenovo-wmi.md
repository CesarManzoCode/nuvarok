---
id: ctl-plataforma-lenovo-wmi
tipo: declaracion
capa: pieza
codigo: usuario/controladores/plataforma/lenovo-wmi
depende_de: [controlador, plataforma, marcas, ctl-plataforma-wmi]
decisiones: [D-011, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-plataforma-lenovo-wmi

## Qué hace y qué promete
Legion, LOQ y Yoga por WMI: perfiles, giro de ventiladores, carga de larga vida, postura de las Yoga y teclas. Fuentes en [I-116](../investigacion/externa/I-116.md).

## Se toca libremente
Textos.

## No tocar sin revisar
Los identificadores, números de función y bits: son del firmware del fabricante y están cotejados en I-116.

## Dónde tener más cuidado
Lenovo reparte los bloques en varios aparatos: cada instancia ofrece lo que declara.

## Pruebas
Ninguna: sin compilar ni probar en hardware (2026-12-26).

## Lo que falta
- El cambio de gráfica y la sobremarcha de las Legion no se han probado en un equipo. No se avisa a la BIOS del estado de la gráfica tras apagarla (`NOTIFYDGPUSTATUS`, 66) ni se sueltan antes sus aparatos.
- El modo «solo integrada automático» (valor 2) no se ofrece.
- En los modelos que cambian de gráfica por una variable de la BIOS (83LT) la orden de la zona de juego puede no bastar.
- Modo extremo y personalizado: no se fijan.
- Datos de capacidades y curvas de ventilador: no se leen ni se fijan.
- La postura de una Yoga solo se sabe cuando llega su suceso; no se enlaza por el bloque de consulta (YMC) solo.
