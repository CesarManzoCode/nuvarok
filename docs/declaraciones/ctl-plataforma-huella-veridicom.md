---
id: ctl-plataforma-huella-veridicom
tipo: declaracion
capa: pieza
codigo: usuario/controladores/plataforma/huella-veridicom
depende_de: [lector-huella, huella, controlador, biblioteca]
decisiones: [D-011, D-029, D-031, D-035, D-061]
errores: []
zonas_protegidas: []
---

# ctl-plataforma-huella-veridicom

El Veridicom 5thSense. Investigación: [I-118](../investigacion/externa/I-118.md).

## Qué hace y qué promete
USB `061a:0110`. El controlador entrega imágenes; [lector-huella](lector-huella.md) registra, verifica e identifica con [huella](huella.md). La huella es la plantilla: se guarda fuera (Exportar e Importar).

- Pide cuadros de 300x288 hasta ver un dedo.

## Se toca libremente
Textos y plazos.

## No tocar sin revisar
- Las órdenes y secuencias son las del aparato (I-118): no cambiarlas sin la fuente.

## Dónde tener más cuidado
- El umbral de coincidencia no está medido con este sensor (ver [huella](huella.md)).

## Pruebas
Ninguna: nada se compiló ni se probó, ni con el aparato.

## Lo que falta
- Probarlo con el aparato.
