---
id: ctl-plataforma-huella-authentec
tipo: declaracion
capa: pieza
codigo: usuario/controladores/plataforma/huella-authentec
depende_de: [lector-huella, huella, controlador, biblioteca]
decisiones: [D-011, D-029, D-031, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-plataforma-huella-authentec

Los sensores de AuthenTec. Investigación: [I-118](../investigacion/externa/I-118.md).

## Qué hace y qué promete
USB `08ff:1600`, `1660`, `1680` a `168f`, `2500`, `2550`, `2580`, `2660`, `2680` a `2691`, `2810`, `5501`, `5731` (AES1610, 1660, 2501, 2550, 2660, 3500 y 4000). El controlador entrega imágenes; [lector-huella](lector-huella.md) registra, verifica e identifica con [huella](huella.md). La huella es la plantilla: se guarda fuera (Exportar e Importar).

- Arma la imagen de los de deslizar con los desplazamientos que mide el sensor.

## Se toca libremente
Textos y plazos.

## No tocar sin revisar
- Las órdenes y secuencias son las del aparato (I-118): no cambiarlas sin la fuente.

## Dónde tener más cuidado
- El umbral de coincidencia no está medido con este sensor (ver [huella](huella.md)).
- Las tablas de registros (`tablas.rs`) se generaron de las fuentes: no se editan a mano.
- Imágenes pequeñas (96x96 y 128x128) dan pocas minucias.

## Pruebas
Ninguna: nada se compiló ni se probó, ni con el aparato.

## Lo que falta
- Probarlo con el aparato.
