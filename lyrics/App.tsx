import { StatusBar } from 'expo-status-bar';
import { useFonts } from 'expo-font';
import { StyleSheet, View } from 'react-native';

import { LyricsPreview } from './src/lyrics/LyricsPreview';

export default function App() {
  const [fontsLoaded] = useFonts([
    {
      fontFamily: 'Inter',
      fontDefinitions: [
        { path: require('./assets/fonts/Inter-Regular.ttf'), weight: 400 },
        { path: require('./assets/fonts/Inter-Medium.ttf'), weight: 500 },
        { path: require('./assets/fonts/Inter-SemiBold.ttf'), weight: 600 },
        { path: require('./assets/fonts/Inter-Bold.ttf'), weight: 700 },
      ],
    },
  ]);

  if (!fontsLoaded) return <View style={styles.root} />;

  return (
    <View style={styles.root}>
      <StatusBar style="light" />
      <LyricsPreview />
    </View>
  );
}

const styles = StyleSheet.create({
  root: {
    flex: 1,
    backgroundColor: '#080809',
  },
});
