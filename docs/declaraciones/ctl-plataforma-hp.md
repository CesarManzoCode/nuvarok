---
id: ctl-plataforma-hp
tipo: declaracion
capa: pieza
codigo: usuario/controladores/plataforma/hp
depende_de: [controlador, plataforma, marcas, ctl-plataforma-wmi]
decisiones: [D-011, D-021, D-029, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-plataforma-hp

## Qué hace y qué promete
HP por los bloques de su BIOS: teclas, tapa de cámara, modo tableta, radios, perfil térmico (también el de Omen y Victus, según la placa) y ventiladores de Omen y Victus. Fuentes en [I-116](../investigacion/externa/I-116.md).

## Se toca libremente
Textos.

## No tocar sin revisar
Los identificadores, números de función y bits: son del firmware del fabricante y están cotejados en I-116.

## Dónde tener más cuidado
El único mando del ventilador es «al máximo» (`Mando::Fijo(100)`) o el firmware.

## Pruebas
Ninguna: sin compilar ni probar en hardware (2026-12-26).

## Lo que falta
- Perfiles de las placas Omen y Victus que no están en las listas de la fuente.
- Límite de carga y luces RGB del teclado: no se ofrecen.
