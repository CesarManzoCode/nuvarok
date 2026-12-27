---
id: ethernet-comun
tipo: declaracion
capa: pieza
codigo: usuario/controladores-comun/ethernet
depende_de: [controlador, biblioteca]
decisiones: [D-011, D-029, D-035]
errores: []
zonas_protegidas: []
---

# ethernet-comun

## Qué hace y qué promete
Lo que comparten los módulos de Ethernet: validar, escribir y resumir direcciones
MAC (`mac`), búferes de DMA por índice (`Buferes`), lectura de cabeceras para sumas
y TSO (`Cabeceras`), PHY estándar por MDIO (`mii`), despertar por PCI (`energia`) y
la detección de una cola que no avanza (`Vigia`).
Fuentes de cada dato de hardware: I-080.

## Se toca libremente
Añadir ayudas nuevas.

## No tocar sin revisar
No hay zonas protegidas.

## Dónde tener más cuidado
`preparar_segmentacion` deja la suma de IPv4 en cero pero no toca su largo total:
el chip que lo quiera en cero lo hace por su cuenta. Todo lo que viene del aparato
se trata como no fiable.

## Pruebas
No hay pruebas automáticas ni se ha probado con la tarjeta: lo escrito se cotejó
solo contra las fuentes de I-080 y no se ha compilado.

## Lo que falta
- `Cabeceras` no entiende extensiones de IPv6 ni doble etiqueta.
